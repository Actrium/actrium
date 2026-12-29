import errorCopy from './actr-error-copy.json';

type ErrorCopy = { title: string; message: string };

const copy: Readonly<Record<string, ErrorCopy>> = errorCopy;
const fallback = errorCopy.ACTR_OPEN_FAILED;

export function describeActrError(value: unknown, detail?: string): ErrorCopy & { code: string; detail?: string } {
  const code =
    typeof value === 'string' && /^[A-Za-z][A-Za-z0-9_]{0,63}$/.test(value)
      ? value
      : 'ACTR_OPEN_FAILED';
  if (/^TAB_00[12]_[A-F0-9]{8}$/.test(code)) {
    return { title: 'App temporarily unavailable', message: 'Please try again later.', code };
  }
  const text = Object.prototype.hasOwnProperty.call(copy, code) ? copy[code] : fallback;
  if (detail && detail.length <= 400 && !/[^ -~]/.test(detail)) {
    return { ...text, code, detail };
  }
  return { ...text, code };
}
