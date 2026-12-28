import { expect, test } from 'bun:test';
import { createHostModules } from './host-modules';
import { createReporter, tabFailure, type Incident } from './diagnostics';
import { NativeServiceStreams } from './service-streams';

const input = { route: 'chat.Send', payloadBase64: 'c2VjcmV0' };
function fixture() {
  const events: Incident[] = [];
  const report = createReporter('tab', 'actr://chat.example?token=secret', {
    reportError: (_, json) => { events.push(JSON.parse(json)); },
  });
  return { report, events };
}

test('a failed send returns a searchable error without leaking the request or credentials', async () => {
  const { report, events } = fixture();
  const service = createHostModules({
    writeClipboardText: async () => {}, hasServiceCapability: true, hasServiceOnCapability: false, authorizeCapability: async () => {},
    report, callActr: async () => ({ success: false, message: JSON.stringify({
      code: 'connection_failed', message: 'Socket closed. Authorization: Bearer secret', payloadBase64: input.payloadBase64,
    }) }),
  })['host:service'];
  const error = await Promise.resolve(service.call(input)).catch(e => e);
  expect(events).toHaveLength(1);
  expect(events[0].errorId).toMatch(/^SVC_001_[A-F0-9]{8}$/);
  expect(error.message).toBe('Service temporarily unavailable. Please try again later. ' + events[0].errorId);
  expect(events[0].message).toContain('Socket closed');
  expect(events[0].code).toBe('connection_failed');
  expect(JSON.stringify(events)).not.toMatch(/secret|c2VjcmV0/);
});

test('timeouts and rejected calls report once while successful business replies are unchanged', async () => {
  const { report, events } = fixture();
  const service = createHostModules({
    hasServiceCapability: true, hasServiceOnCapability: false, writeClipboardText: async () => {}, report, authorizeCapability: async () => {},
    callActr: async ({ route }) => {
      if (route === 'throw') throw new Error('socket failed');
      if (route === 'timeout') await Bun.sleep(20);
      return { success: true, payloadBase64: 'AQ==' };
    },
  })['host:service'];
  expect(await service.call(input)).toEqual({ payloadBase64: 'AQ==' });
  expect(events).toHaveLength(0);
  await expect(service.call({ ...input, route: 'throw' })).rejects.toThrow('SVC_001_');
  await expect(service.call({ ...input, route: 'timeout', timeoutMs: 1 })).rejects.toThrow('SVC_002_');
  expect(events).toHaveLength(2);
  expect(events[0].errorId).not.toBe(events[1].errorId);
});

test('stream failure reports once across listeners and preserves the native code', async () => {
  const { report, events } = fixture();
  let emit!: (event: unknown) => void;
  const streams = new NativeServiceStreams('tab', {
    subscribeServiceStream: async () => 's', unsubscribeServiceEvents() {},
  }, listener => { emit = listener; return () => {}; }, undefined, report);
  const replies: string[] = [];
  for (let i = 0; i < 2; i++) streams.subscribe(chunk => replies.push(chunk.error!));
  await streams.register('reply');
  emit({ tabId: 'tab', subscriptionId: 's', streamId: 'reply', sequence: '0', payloadBase64: '',
    error: 'socket disconnected', errorCode: 'realm_service_stream_failed' });
  expect(events).toHaveLength(1);
  expect(events[0].code).toBe('realm_service_stream_failed');
  expect(replies[0]).toContain(events[0].errorId);
  expect(replies[1]).toBe(replies[0]);
  streams.dispose();
});

test('expected application errors keep their code, unexpected failures lose raw UI details', () => {
  const { report, events } = fixture();
  expect(tabFailure(report, 'ACTR_INVITE_USED', 'used').code).toBe('ACTR_INVITE_USED');
  expect(events).toHaveLength(0);
  const failure = tabFailure(report, 'GUEST_ROOT_CRASHED', new Error('render failed'));
  expect(failure.code).toMatch(/^TAB_002_[A-F0-9]{8}$/);
  expect(failure.code).toBe(events[0].errorId);
  expect(events[0].message).toBe('render failed');
});

test('a terminal frame during registration keeps one ID for the listener and the rejected registration', async () => {
  const { report, events } = fixture();
  let emit!: (event: unknown) => void;
  const streams = new NativeServiceStreams('tab', {
    subscribeServiceStream: async () => {
      emit({ tabId: 'tab', subscriptionId: 'early', streamId: 'reply', sequence: '0', payloadBase64: '',
        error: 'Connection interrupted', errorCode: 'realm_service_stream_failed' });
      return 'early';
    },
    unsubscribeServiceEvents() {},
  }, listener => { emit = listener; return () => {}; }, undefined, report);
  const service = createHostModules({
    hasServiceCapability: true, hasServiceOnCapability: false, report,
    authorizeCapability: async () => {}, writeClipboardText: async () => {},
    callActr: async () => ({ success: true }), serviceStreams: streams,
  })['host:service-stream'];
  let received = '';
  streams.subscribe(chunk => { received = chunk.error ?? ''; });
  await expect(service.register({ streamId: 'reply' })).rejects.toThrow('SVC_001_');
  expect(events).toHaveLength(1);
  expect(received).toContain(events[0].errorId);
  streams.dispose();
});

test('an authorization refusal is not a transport failure', async () => {
  const { report, events } = fixture();
  const host = createHostModules({
    hasServiceCapability: true, hasServiceOnCapability: false, report,
    authorizeCapability: async () => { throw new Error('Permission denied'); },
    writeClipboardText: async () => {}, callActr: async () => ({ success: true }),
  });
  await expect(host['host:service-stream'].register({ streamId: 'reply' })).rejects.toThrow('Permission denied');
  expect(events).toHaveLength(0);
});
