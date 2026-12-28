import { EditorView, basicSetup } from 'codemirror';

let view;

export function open(text) {
  view = new EditorView({
    doc: text,
    parent: document.body,
    extensions: [
      basicSetup,
      EditorView.lineWrapping,
      EditorView.contentAttributes.of({ spellcheck: 'false', autocorrect: 'off', autocapitalize: 'off' }),
      EditorView.theme({
        '&': { height: '100vh', fontSize: '14px' },
        '.cm-scroller': { fontFamily: 'ui-monospace, monospace', lineHeight: '1.6' },
        '.cm-content': { padding: '12px 0' },
        '.cm-line': { padding: '0 14px' },
        '&.cm-focused': { outline: 'none' },
        '@media (prefers-color-scheme: dark)': {
          '&': { color: '#eef1f5', backgroundColor: '#171a21' },
          '.cm-gutters': { color: '#abb4c1', backgroundColor: '#202530', border: 'none' },
          '.cm-cursor': { borderLeftColor: '#eef1f5' },
          '&.cm-focused .cm-selectionBackground, .cm-selectionBackground': { backgroundColor: '#304870' },
        },
      }),
    ],
  });
  view.focus();
}

// Prevent edits between taking a snapshot and dismissing the editor.
export function snapshot() {
  if (view.composing) throw new Error('Text composition is still active.');
  const text = view.state.doc.toString();
  document.body.inert = true;
  return text;
}

export function resume() {
  document.body.inert = false;
  view.focus();
}
