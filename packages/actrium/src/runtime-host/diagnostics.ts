export type Incident = {
  errorId: string;
  source: 'keel-host' | 'renderer';
  code: string;
  tabUrl: string;
  message: string;
};

type Bridge = { reportError(tab: string, json: string): void | Promise<unknown> };
export type Reporter = ReturnType<typeof createReporter>;

export const appUnavailable = 'App temporarily unavailable. Please try again later.';
const serviceUnavailable = 'Service temporarily unavailable. Please try again later.';

function sanitize(message: string): string {
  return message.slice(0, 2048)
    .replace(/\b(?:https?|actr|file|wss?):\/\/[^\s]+/gi, '[url]')
    .replace(/\b(?:authorization|bearer|cookie|password|secret|token|invite|api[_-]?key|payloadBase64)\b.*$/gim, '[redacted]')
    .replace(/[a-z0-9+/=_-]{48,}/gi, '[redacted]');
}

function diagnostic(cause: unknown, code: string) {
  const text = cause instanceof Error ? cause.message : String(cause);
  if (!text.trimStart().startsWith('{')) return { code, message: sanitize(text) };
  try {
    const parsed = JSON.parse(text);
    const failure = parsed.error ?? parsed;
    const nativeCode = failure.userInfo?.code ?? failure.code;
    return {
      code: typeof nativeCode === 'string' && /^[\w.-]{1,80}$/.test(nativeCode) ? nativeCode : code,
      message: typeof failure.message === 'string' ? sanitize(failure.message) : 'Invalid error response',
    };
  } catch {
    return { code, message: 'Malformed error response' };
  }
}

export function createReporter(tab: string, url: string | undefined, bridge: Bridge | undefined) {
  return (prefix: 'TAB_001' | 'TAB_002' | 'SVC_001' | 'SVC_002', code: string, cause: unknown) => {
    const suffix = Math.floor(Math.random() * 0x100000000).toString(16).padStart(8, '0').toUpperCase();
    const errorId = prefix + '_' + suffix;
    const incident: Incident = {
      errorId,
      source: prefix === 'TAB_002' ? 'renderer' : 'keel-host',
      tabUrl: url?.split(/[?#]/, 1)[0].slice(0, 512) ?? '',
      ...diagnostic(cause, code),
    };
    const failed = () => console.warn('[Actrium] Could not report error', errorId);
    try {
      if (bridge) void Promise.resolve(bridge.reportError(tab, JSON.stringify(incident))).catch(failed);
      else failed();
    } catch {
      failed();
    }
    return errorId;
  };
}

export function tabFailure(report: Reporter, code: string, cause: unknown, detail?: string) {
  if (code === 'GUEST_ROOT_CRASHED') return { code: report('TAB_002', code, cause) };
  if (code === 'GUEST_START_FAILED' || code === 'PACKAGE_INVALID') return { code: report('TAB_001', code, cause) };
  return { code, detail };
}

export function serviceFailure(report: Reporter, cause: unknown, code = 'service_call_failed') {
  const message = cause instanceof Error ? cause.message : String(cause);
  const timeout = /timeout|timed[ _]out|did not reply/i.test(message);
  const id = report(timeout ? 'SVC_002' : 'SVC_001', code, cause);
  return serviceUnavailable + ' ' + id;
}

export class ReportedStreamError extends Error {}
export class StreamRegistrationCancelled extends Error {
  constructor() { super('Service DataStream registration was cancelled.'); }
}

export async function serviceOperation<T>(report: Reporter | undefined, operation: () => Promise<T>): Promise<T> {
  try {
    return await operation();
  } catch (cause) {
    if (!report || cause instanceof ReportedStreamError || cause instanceof StreamRegistrationCancelled) {
      throw cause;
    }
    throw new Error(serviceFailure(report, cause));
  }
}
