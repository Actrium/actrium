import { expect, mock, test, spyOn } from 'bun:test';
import React, { act } from 'react';
import { create } from 'react-test-renderer';
import zh from './locales/zh-Hans/plantuml.json';

const copy = mock(() => {});
const settings = { AppleLanguages: ['en-US'] };
mock.module('react-native', () => ({
  NativeModules: { SettingsManager: { settings } }, Pressable: 'button', Text: 'text', View: 'view',
}));
mock.module('./DocumentSelectionSurface', () => ({ useCopyCode: () => copy }));
const { PlantumlError, plantumlFailure } = await import('./guest-plantuml-error');
const denied = 'Unsupported Guest PlantUML diagram.: engine=plantuml';
const native = 'supramark_plantuml_render returned 2: engine=plantuml';

test('only identifies resource references on explicit policy rejection', () => {
  for (const line of ['!include file', '!includeurl https://example.org', 'title %getenv("NAME")',
    'title %load_json("file")', 'A -> B: <img:file>']) {
    expect(plantumlFailure(denied, line)).toBe('resource');
    expect(plantumlFailure(native, line)).toBe('failed');
  }
  expect(plantumlFailure(denied, 'package "Example" {')).toBe('unsupported');
  expect(plantumlFailure(denied, 'title !include example')).toBe('unsupported');
});

test.each(['en-US', 'zh-Hans'])('localized, collapsible original source and copy in %s', async language => {
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  settings.AppleLanguages = [language];
  const code = '@startuml\n!include private.puml\n@enduml';
  const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let renderer;
  try {
    await act(async () => {
      renderer = create(<PlantumlError code={code} error={denied} />);
    });
    const tree = () => JSON.stringify(renderer.toJSON());
    expect(tree()).toContain(language === 'en-US' ? 'external resources' : zh.resource);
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
    expect(tree()).toContain(language === 'en-US' ? 'Copy failed' : zh.copyFailed);
    await press(0);
    expect(tree()).not.toContain('private.puml');
  } finally {
    await act(() => renderer?.unmount());
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
    warn.mockRestore();
  }
});
