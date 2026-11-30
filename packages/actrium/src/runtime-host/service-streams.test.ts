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
