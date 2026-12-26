import { expect, mock, test, spyOn } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';
import zhHant from './locales/zh-Hant/diagram.json';
import zh from './locales/zh-Hans/diagram.json';

const copy = mock(() => {});
const NativeModules = {};
const constants = {};
mock.module('react-native', () => ({
  I18nManager: { getConstants: () => constants },
  NativeModules, Pressable: 'button', Text: 'text', View: 'view',
}));
mock.module('./DocumentSelectionSurface', () => ({ useCopyCode: () => copy }));
const { DiagramError, diagramFailure } = await import('./guest-diagram-error');
const denied = { code: 'RESOURCE_DENIED', message: 'Resource blocked' };

test('recognizes both structured and RN engine wrapped denials without inspecting source', () => {
  expect(diagramFailure(denied)).toBe('resource');
  expect(diagramFailure({ code: 'render_error', message: 'PlantUML resource access denied' })).toBe('resource');
  expect(diagramFailure({ code: 'render_error', message: 'supramark_plantuml_render returned 2' })).toBe('failed');
});

test('uses the resource explanation for specific Graphviz and Vega loader errors', () => {
  expect(diagramFailure({ message: 'dot rendering failed: Guest Graphviz diagrams cannot load external files.' })).toBe('resource');
  expect(diagramFailure({ message: 'vega-lite rendering failed: Guest charts cannot load external resources.' })).toBe('resource');
  expect(diagramFailure({
    message: 'dot rendering failed', details: 'Guest Graphviz diagrams cannot load external files.',
  })).toBe('resource');
  expect(diagramFailure({
    message: 'vega-lite rendering failed', details: 'Guest charts cannot load external resources.',
  })).toBe('resource');
  expect(diagramFailure({ message: 'mermaid rendering failed: invalid label' })).toBe('failed');
});

test.each([
  ['en-US', 'legacy', { resource: 'external resources', copyFailed: 'Copy failed' }],
  ['zh-Hans', 'legacy', zh],
  ['zh_CN', 'i18n', zh],
  ['zh-Hans-CN', 'bridgeless', zh],
  ['zh-Hant', 'legacy', zhHant],
  ['zh-TW', 'bridgeless', zhHant],
  ['zh_HK', 'i18n', zhHant],
  ['zh-MO', 'legacy', zhHant],
])('localized, collapsible original source and copy in %s via %s', async (language, host, labels) => {
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  constants.localeIdentifier = host === 'i18n' ? language : undefined;
  const settings = { AppleLanguages: host === 'i18n' ? [] : [language] };
  NativeModules.SettingsManager = host === 'bridgeless' ? { getConstants: () => ({ settings }) } : { settings };
  const code = '@startuml\n!include private.puml\n@enduml';
  const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let renderer;
  try {
    await act(async () => {
      renderer = create(<DiagramError code={code} error={denied} />);
    });
    const tree = () => JSON.stringify(renderer.toJSON());
    expect(tree()).toContain(labels.resource);
    expect(tree()).not.toContain('private.puml');
    expect(tree()).not.toContain('engine=');
    expect(JSON.stringify(warn.mock.calls)).not.toContain('private.puml');
    const press = index => act(() => renderer.root.findAllByType('button')[index].props.onPress());
    await press(0);
    expect(renderer.root.findAllByType('text').some(t => t.props.children === code)).toBe(true);
    await press(1);
    expect(copy).toHaveBeenCalledWith(code);
    copy.mockRejectedValueOnce(new Error('Clipboard unavailable'));
    await press(1);
    expect(tree()).toContain(labels.copyFailed);
    await press(0);
    expect(tree()).not.toContain('private.puml');
  } finally {
    await act(() => renderer?.unmount());
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
    warn.mockRestore();
  }
});
