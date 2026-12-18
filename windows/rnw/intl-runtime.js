// Hermes Windows crashes in native code when the requested date locale list is
// empty (microsoft/hermes-windows#198). Install before loading any host pages.
const { I18nManager, TurboModuleRegistry } = require('react-native');
const renderer = TurboModuleRegistry.get('ActriumRenderer');
// Windows alternate sort names (e.g. de-DE_phoneb) are not BCP 47 tags.
const locale = renderer?.regionalLocale?.() || I18nManager.getConstants().localeIdentifier || 'en-US';
const regionalLocale = locale.split('_', 1)[0];

function dateArguments(args) {
  const locales = args[0];
  if (locales === undefined) {
    args[0] = regionalLocale;
  } else if (typeof locales !== 'string') {
    // Let Hermes validate the receiver and read the date before any locale getters run.
    args[0] = {
      get length() {
        const requested = Intl.getCanonicalLocales(locales);
        const list = requested.length ? requested : [regionalLocale];
        Object.assign(this, list);
        return list.length;
      },
    };
  }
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
