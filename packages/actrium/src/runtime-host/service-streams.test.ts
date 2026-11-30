import { expect, test } from 'bun:test';
import { NativeServiceStreams } from './service-streams';

test('routes chunks only to the tab and registration that own the stream', async () => {
  const seen: string[] = [];
  let listener: ((event: unknown) => void) | undefined;
  let attempt = 0;
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => String(++attempt),
    unsubscribeServiceEvents: () => {},
  }, (handler) => {
    listener = handler;
    return () => { listener = undefined; };
  });
  const unsubscribe = streams.subscribe((chunk) => seen.push(chunk.sequence));
  const event = { tabId: 'one', streamId: 'reply', subscriptionId: '1', sequence: '1', payloadBase64: '' };
  await streams.register('reply');
  listener?.({ ...event, tabId: 'two' });
  listener?.(event);
  streams.unregister('reply');
  await streams.register('reply');
  listener?.(event);
  listener?.({ ...event, subscriptionId: '2', sequence: '2' });
  expect(seen).toEqual(['1', '2']);
  unsubscribe();
  streams.dispose();
});

test('unregisters a native subscription that resolves after the bridge closes', async () => {
  let resolve: ((id: string) => void) | undefined;
  const released: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: () => new Promise((done) => { resolve = done; }),
    unsubscribeServiceEvents: (_tabId, id) => { released.push(id); },
  }, () => () => {});
  const registration = streams.register('reply');
  streams.dispose();
  resolve?.('late');
  await expect(registration).rejects.toThrow('cancelled');
  expect(released).toEqual(['late']);
});

test('delivers early reply frames only for the confirmed subscription', async () => {
  let resolve!: (id: string) => void;
  let emit!: (event: unknown) => void;
  const seen: string[] = [];
  const released: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: () => new Promise((done) => { resolve = done; }),
    unsubscribeServiceEvents: (_tab, id) => { released.push(id); },
  }, (handler) => {
    emit = handler;
    return () => {};
  });
  streams.subscribe((chunk) => seen.push(chunk.errorCode ?? chunk.sequence));
  const registration = streams.register('reply');
  const event = { tabId: 'one', streamId: 'reply', subscriptionId: 'current', payloadBase64: '' };
  emit({ ...event, subscriptionId: 'stale', sequence: '9' });
  emit({ ...event, sequence: '1' });
  emit({ ...event, sequence: '2', error: 'Service changed', errorCode: 'realm_service_peer_changed' });
  expect(seen).toEqual([]);
  resolve('current');
  await expect(registration).rejects.toThrow('Service changed');
  expect(seen).toEqual(['1', 'realm_service_peer_changed']);
  expect(released).toEqual([]);
  streams.dispose();
});

test('cancels a pending native registration before registering the same stream again', async () => {
  let resolve!: (id: string) => void;
  const operations: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: () => {
      operations.push('register');
      if (operations.length === 1) return new Promise((done) => { resolve = done; });
      if (!operations.includes('unregister first')) return Promise.reject(new Error('Duplicate stream'));
      return Promise.resolve('second');
    },
    unsubscribeServiceEvents: (_tab, id) => { operations.push(`unregister ${id}`); },
  }, () => () => {});
  const first = streams.register('reply');
  streams.unregister('reply');
  const second = streams.register('reply');
  resolve('first');
  await expect(first).rejects.toThrow('cancelled');
  await expect(second).resolves.toBeUndefined();
  expect(operations).toEqual(['register', 'unregister first', 'register']);
  streams.dispose();
});

test('rejects and releases a registration when its early frame buffer fills', async () => {
  let resolve!: (id: string) => void;
  let emit!: (event: unknown) => void;
  const released: string[] = [];
  const seen: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: () => new Promise((done) => { resolve = done; }),
    unsubscribeServiceEvents: (_tab, id) => { released.push(id); },
  }, (handler) => {
    emit = handler;
    return () => {};
  });
  streams.subscribe(({ sequence }) => seen.push(sequence));
  const registration = streams.register('reply');
  for (let i = 0; i < 257; i++) {
    emit({ tabId: 'one', streamId: 'reply', subscriptionId: 'first', sequence: String(i), payloadBase64: '' });
  }
  resolve('first');
  await expect(registration).rejects.toThrow('early frame buffer');
  expect(seen).toEqual([]);
  expect(released).toEqual(['first']);
  streams.dispose();
});

test('delivers a native stream failure to its subscribers and retires that registration', async () => {
  const listeners = new Set<(event: unknown) => void>();
  const seen: { error?: string; errorCode?: string }[] = [];
  const released: string[] = [];
  let attempt = 0;
  let stopWatching = 0;
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => String(++attempt),
    unsubscribeServiceEvents: (_tabId, id) => { released.push(id); },
  }, (handler) => {
    listeners.add(handler);
    return () => { listeners.delete(handler); };
  });
  streams.subscribe(({ error, errorCode }) => seen.push({ error, errorCode }));
  streams.subscribe(({ error, errorCode }) => seen.push({ error, errorCode }));
  await streams.register('reply', () => () => { stopWatching += 1; });
  const event = { tabId: 'one', streamId: 'reply', subscriptionId: '1', sequence: '2', payloadBase64: '' };
  for (const listener of listeners) {
    listener({ ...event, error: 'IPC queue full', errorCode: 'realm_service_stream_delivery_failed' });
  }
  await Promise.resolve();
  for (const listener of listeners) listener(event);
  const failure = { error: 'IPC queue full', errorCode: 'realm_service_stream_delivery_failed' };
  expect(seen).toEqual([failure, failure]);
  expect(stopWatching).toBe(1);
  expect(released).toEqual([]);
  await expect(streams.register('reply')).resolves.toBeUndefined();
  streams.dispose();
});

test('retires streams after their last chunk listener unsubscribes', async () => {
  const listeners = new Set<(event: unknown) => void>();
  const released: string[] = [];
  let attempt = 0;
  let stopWatching = 0;
  let delivered = 0;
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => String(++attempt),
    unsubscribeServiceEvents: (_tabId, id) => { released.push(id); },
  }, (handler) => {
    listeners.add(handler);
    return () => { listeners.delete(handler); };
  });
  const unsubscribe = streams.subscribe(() => { delivered += 1; });
  await streams.register('reply', () => () => { stopWatching += 1; });
  await streams.register('other');
  unsubscribe();
  for (const listener of listeners) {
    listener({
      tabId: 'one', streamId: 'reply', subscriptionId: '1', sequence: '1', payloadBase64: '',
      error: 'Service is unavailable', errorCode: 'realm_service_peer_lost',
    });
  }

  await expect(streams.register('reply')).resolves.toBeUndefined();
  expect(delivered).toBe(0);
  expect(stopWatching).toBe(1);
  streams.unregister('reply');
  expect(listeners.size).toBe(1);
  streams.unregister('other');
  expect(listeners.size).toBe(0);
  expect(released).toEqual(['3', '2']);
  streams.dispose();
});

test('observes native failure before a stream has any chunk listeners', async () => {
  let emit: ((event: unknown) => void) | undefined;
  const released: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => {
      emit?.({
        tabId: 'one', streamId: 'reply', subscriptionId: 'early', sequence: '1', payloadBase64: '',
        error: 'Service is unavailable', errorCode: 'realm_service_peer_lost',
      });
      return 'early';
    },
    unsubscribeServiceEvents: (_tabId, id) => { released.push(id); },
  }, (listener) => {
    emit = listener;
    return () => { emit = undefined; };
  });

  await expect(streams.register('reply')).rejects.toThrow('Service is unavailable');
  expect(emit).toBeUndefined();
  expect(released).toEqual([]);
  streams.dispose();
});
