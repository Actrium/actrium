import type { NativePreview } from './native-preview';
import type { PdfSource } from './pdf-preview';

export type TextPreview = {
  name: string;
  kind: 'text' | 'markdown' | 'json';
  // Native code leaves the bytes on disk when they exceed the preview budget.
  text: string | null;
};

export type TextEditor = {
  place: (session: number, top: number | null) => Promise<void>;
  save: (session: number) => Promise<string>;
};

export type AttachmentPreview = { fileId: string; exportFile?: () => Promise<{ saved: boolean }> } & (
  | { uri: string; name: string }
  | PdfSource
  | NativePreview
  | (TextPreview & { editor?: TextEditor; openExternal: () => Promise<void> })
);

export function textPreview(value: unknown): TextPreview {
  if (!value || typeof value !== 'object' || !('name' in value) || typeof value.name !== 'string' ||
      !('text' in value) || (value.text !== null && (typeof value.text !== 'string' || value.text.length > 65536))) {
    throw new Error('Invalid native text preview.');
  }
  const { name, text } = value;
  const ext = /\.(txt|csv|tsv|xml|yaml|yml|log|jsonl|toml|ini|md|markdown|json)$/i.exec(name)?.[1]?.toLowerCase();
  if (!ext) throw new Error('Unsupported native text preview.');
  const kind = ext === 'md' || ext === 'markdown' ? 'markdown' : ext === 'json' ? 'json' : 'text';
  return { name, kind, text: text === null ? null : text.replace(/^\uFEFF/, '') };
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
