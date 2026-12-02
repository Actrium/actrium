import { expect, test } from 'bun:test';
import { NativeServiceStreams } from './service-streams';

test('replays registered data that arrived before the first chunk listener', async () => {
  let emit!: (event: unknown) => void;
  const received: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => 'current',
    unsubscribeServiceEvents: () => {},
  }, (listener) => {
    emit = listener;
    return () => {};
  });
  await streams.register('reply');
  emit({ tabId: 'one', subscriptionId: 'current', streamId: 'reply', sequence: '1', payloadBase64: 'AA==' });
  const stop = streams.subscribe((chunk) => received.push(chunk.sequence));
  emit({ tabId: 'one', subscriptionId: 'current', streamId: 'reply', sequence: '2', payloadBase64: 'AA==' });
  expect(received).toEqual(['1', '2']);
  stop();
  streams.dispose();
});

test('contains invalid native chunks and releases only the affected registration', async () => {
  let emit!: (event: unknown) => void;
  const failures: string[] = [];
  const releases: string[] = [];
  let attempt = 0;
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: async () => String(++attempt),
    unsubscribeServiceEvents: (_tab, id) => { releases.push(id); },
  }, (listener) => {
    emit = listener;
    return () => {};
  });
  streams.subscribe((chunk) => failures.push(chunk.errorCode ?? chunk.streamId));
  await streams.register('reply');
  await streams.register('other');
  const frame = { tabId: 'one', subscriptionId: '1', streamId: 'reply', sequence: '1', payloadBase64: 'bad!' };
  expect(() => emit(frame)).not.toThrow();
  emit({ ...frame, subscriptionId: '2', streamId: 'other', payloadBase64: 'AA==' });
  expect(failures).toEqual(['realm_service_stream_invalid_chunk', 'other']);
  expect(releases).toEqual(['1']);
  streams.dispose();
});

test('does not apply a malformed chunk from an older subscription during registration', async () => {
  let emit!: (event: unknown) => void;
  let accept!: (id: string) => void;
  const received: string[] = [];
  const released: string[] = [];
  const streams = new NativeServiceStreams('one', {
    subscribeServiceStream: () => new Promise((resolve) => { accept = resolve; }),
    unsubscribeServiceEvents: (_tab, id) => { released.push(id); },
  }, (listener) => {
    emit = listener;
    return () => {};
  });
  streams.subscribe((chunk) => received.push(chunk.errorCode ?? chunk.sequence));
  const pending = streams.register('reply');
  const frame = { tabId: 'one', streamId: 'reply', sequence: '1' };
  emit({ ...frame, subscriptionId: 'old', payloadBase64: 'bad!' });
  emit({ ...frame, subscriptionId: 'current', payloadBase64: 'AA==' });
  accept('current');
  await pending;
  expect(received).toEqual(['1']);
  expect(released).toEqual([]);
  streams.dispose();
  expect(released).toEqual(['current']);
});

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

test('one stream filling its early buffer leaves another stream usable', async () => {
  let emit!: (event: unknown) => void;
  const streams = new NativeServiceStreams('tab', {
    subscribeServiceStream: async (_tab, streamId) => streamId,
    unsubscribeServiceEvents: () => {},
  }, (listener) => {
    emit = listener;
    return () => {};
  });
  await streams.register('busy');
  await streams.register('other');
  for (let sequence = 1; sequence <= 257; sequence++) {
    emit({ tabId: 'tab', subscriptionId: 'busy', streamId: 'busy', sequence: String(sequence), payloadBase64: '' });
  }
  emit({ tabId: 'tab', subscriptionId: 'other', streamId: 'other', sequence: '1', payloadBase64: 'YQ==' });
  const other: string[] = [];
  streams.subscribe((frame) => { if (frame.streamId === 'other') other.push(frame.payloadBase64); });
  await Promise.resolve();
  expect(other).toEqual(['YQ==']);
  streams.dispose();
});
