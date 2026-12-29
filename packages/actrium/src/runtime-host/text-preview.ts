import type { NativePreview } from './native-preview';
import type { PdfSource } from './pdf-preview';

export type TextPreview = {
  name: string;
  kind: 'text' | 'markdown' | 'json';
  // Native code leaves the bytes on disk when they exceed the preview budget.
  text: string | null;
  pages?: { count: number; load: (index: number) => Promise<string> };
};

export type AttachmentPreview = { fileId: string; exportFile?: () => Promise<{ saved: boolean }> } & (
  | { uri: string; name: string }
  | PdfSource
  | NativePreview
  | (TextPreview & { openExternal: () => Promise<void> })
);

// Desktop hosts check the 16 MiB byte limit before reading. One page can include
// three extra bytes to keep a UTF-8 scalar intact at the start of the page.
function readTextPage(value: unknown, desktop: boolean) {
  const maxLength = desktop ? 1024 * 1024 + 3 : 65536;
  if (!value || typeof value !== 'object' || !('name' in value) || typeof value.name !== 'string' ||
      !('text' in value) || (value.text !== null &&
        (typeof value.text !== 'string' || value.text.length > maxLength))) {
    throw new Error('Invalid native text preview.');
  }
  const count = 'pageCount' in value ? value.pageCount : 1;
  const version = 'version' in value ? value.version : undefined;
  if (typeof count !== 'number' || !Number.isInteger(count) || count < 1 || count > 16) {
    throw new Error('Invalid text preview page count.');
  }
  if (count > 1 && (!desktop || value.text === null || typeof version !== 'string' || !version)) {
    throw new Error('Invalid paged text preview.');
  }
  return { name: value.name, text: value.text, count, version };
}

export function textPreview(value: unknown, loadPage?: (index: number) => Promise<unknown>): TextPreview {
  const { name, text, count, version } = readTextPage(value, Boolean(loadPage));
  const ext = /\.(txt|md|markdown|json)$/i.exec(name)?.[1]?.toLowerCase();
  if (!ext) throw new Error('Unsupported native text preview.');
  const first = text === null ? null : text.replace(/^\uFEFF/, '');
  if (count === 1 || !loadPage) {
    const kind = ext === 'txt' ? 'text' : ext === 'json' ? 'json' : 'markdown';
    return { name, kind, text: first };
  }
  // A page can start inside a JSON value or Markdown block. Show the source.
  const load = async (index: number) => {
    if (!Number.isInteger(index) || index < 0 || index >= count) throw new Error('Invalid page index.');
    const page = readTextPage(await loadPage(index), true);
    if (page.name !== name || page.count !== count || page.version !== version || page.text === null) {
      throw new Error('Text preview changed.');
    }
    return index === 0 ? page.text.replace(/^\uFEFF/, '') : page.text;
  };
  return { name, kind: 'text', text: first, pages: { count, load } };
}

type Part = { kind: 'key' | 'string' | 'number' | 'literal' | 'punctuation'; text: string };

// Validate without reserializing. Rewriting the parsed object loses duplicate keys and integer precision.
export function formatJson(source: string): Part[] | null {
  try {
    JSON.parse(source);
  } catch (error) {
    if (error instanceof SyntaxError || error instanceof RangeError) return null;
    throw error;
  }
  const parts: Part[] = [];
  let depth = 0;
  let previous = '';
  const tokens = /"(?:[^"\\]|\\.)*"|[^\s{}\[\],:"]+|[{}\[\],:]/g;
  let match: RegExpExecArray | null;
  while ((match = tokens.exec(source))) {
    const token = match[0];
    if (parts.length >= 2048 || depth > 64) return null;
    const closing = token === '}' || token === ']';
    const afterOpen = previous === '{' || previous === '[';
    if (closing) depth--;
    if (previous === ',' || (afterOpen && !closing) || (closing && !afterOpen)) {
      parts.push({ kind: 'punctuation', text: '\n' + '  '.repeat(depth) });
    }
    if (token === ':') {
      parts[parts.length - 1]!.kind = 'key';
      parts.push({ kind: 'punctuation', text: ': ' });
    } else {
      const kind = token.startsWith('"') ? 'string' : /^[-0-9]/.test(token) ? 'number'
        : /^[tfn]/.test(token) ? 'literal' : 'punctuation';
      parts.push({ kind, text: token });
    }
    if (token === '{' || token === '[') depth++;
    previous = token;
  }
  return parts;
}
