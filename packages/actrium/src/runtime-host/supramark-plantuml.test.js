import { expect, mock, test } from 'bun:test';

// Exercise the published JS adapter and the engine registry together.
const trusted = mock(async () => '<svg/>');
const restricted = mock(async () => '<svg id="restricted"/>');
const native = { render: trusted, renderRestricted: restricted };
mock.module('react-native', () => ({
  NativeModules: { SupramarkPlantumlNative: native },
  Platform: { OS: 'macos', select: options => options.default },
}));
mock.module('@goaskaway/supramark-d2-native-rn', () => ({}));
mock.module('@goaskaway/supramark-markdown-native-rn', () => ({}));
mock.module('@goaskaway/supramark-mermaid-native-rn', () => ({}));
await import('./supramark-runtime');
const { createReactNativeDiagramEngine } = await import('@goaskaway/supramark-engines/rn');
const engine = createReactNativeDiagramEngine();
const render = code => engine.render({ engine: 'plantuml', code });

test('the Guest override replaces the default trusted registration', async () => {
  expect(await render('Alice -> Bob')).toMatchObject({ success: true, payload: '<svg id="restricted"/>' });
  restricted.mockRejectedValueOnce(Object.assign(new Error('PlantUML resource access denied'), {
    code: 'RESOURCE_DENIED',
  }));
  expect(await render('!include private.puml')).toMatchObject({
    success: false,
    error: { code: 'render_error', message: 'PlantUML resource access denied' },
  });
  expect(trusted).not.toHaveBeenCalled();
});

test('an outdated native module never receives Guest source through render', async () => {
  native.renderRestricted = undefined;
  try {
    const result = await render('Alice -> Bob');
    expect(result.success).toBe(false);
    expect(result.error.message).toContain('Restricted PlantUML rendering unavailable');
    expect(trusted).not.toHaveBeenCalled();
  } finally {
    native.renderRestricted = restricted;
  }
});
