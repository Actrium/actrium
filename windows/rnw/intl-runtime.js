// Hermes Windows crashes in native code when the requested date locale list is
// empty (microsoft/hermes-windows#198). Install before loading any host pages.
const { I18nManager, TurboModuleRegistry } = require('react-native');
const renderer = TurboModuleRegistry.getEnforcing('ActriumRenderer');
const regionalLocale = renderer.regionalLocale() || I18nManager.getConstants().localeIdentifier;

function dateArguments(args) {
  const locales = args[0];
  if (typeof locales === 'string') return args;
  // Canonicalize array-like inputs once so getters are not evaluated twice.
  const requested = locales === undefined ? [] : Intl.getCanonicalLocales(locales);
  args[0] = requested.length ? requested : regionalLocale;
  return args;
}

const dateCalls = {
  apply(target, receiver, args) {
    return Reflect.apply(target, receiver, dateArguments(args));
  },
};

for (const name of ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString']) {
  Date.prototype[name] = new Proxy(Date.prototype[name], dateCalls);
}

// DateTimeFormat can be called with or without new. Keep the native prototype,
// static methods and subclass construction intact.
Intl.DateTimeFormat = new Proxy(Intl.DateTimeFormat, {
  ...dateCalls,
  construct(target, args, newTarget) {
    return Reflect.construct(target, dateArguments(args), newTarget);
  },
});
Intl.DateTimeFormat.prototype.constructor = Intl.DateTimeFormat;
