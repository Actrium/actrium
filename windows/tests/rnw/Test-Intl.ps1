param([Parameter(Mandatory)][string] $Hermes)

$ErrorActionPreference = 'Stop'
$runtime = Join-Path $PSScriptRoot '../../rnw/intl-runtime.js'
$setup = @'
function require(name) {
  if (name !== 'react-native') throw new Error(name);
  return {
    TurboModuleRegistry: {get(key) {
      if (key !== 'ActriumRenderer') throw new Error(key);
      return nativeRenderer;
    }},
    I18nManager: {getConstants() { return {localeIdentifier: 'fr-FR'}; }},
  };
}
const defaultLocale = nativeRenderer?.regionalLocale() ? 'de-DE' : 'fr-FR';
const nativeFormatter = Intl.DateTimeFormat;
const date = new Date(1797486000000);
const methods = ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString'];
const nativeMethods = methods.map(function(name) { return Date.prototype[name]; });
'@
$tests = @'
function equal(actual, expected) {
  if (actual !== expected) throw new Error(String(actual) + ' != ' + expected);
}
// Native Date methods read the time before evaluating a locale list.
methods.forEach(function(name, i) {
  const value = new Date(0);
  let reads = 0;
  const locales = {
    get length() { reads++; value.setTime(date.getTime()); return 1; },
    0: 'en-US',
  };
  equal(new Date(NaN)[name](locales), 'Invalid Date');
  equal(reads, 0);
  equal(value[name](locales), nativeMethods[i].call(new Date(0), 'en-US'));
  equal(reads, 1);
});
function Derived() {}
Derived.prototype = Object.create(Intl.DateTimeFormat.prototype);
equal(Reflect.construct(Intl.DateTimeFormat, [], Derived) instanceof Derived, true);
equal(new Date(NaN).toLocaleString(), 'Invalid Date');
const options = {timeZone: 'UTC'};
for (const args of [[], [undefined, options], [[], options], [{}, options], ['en-US', options], [['en-US'], options]]) {
  const locale = args[0] && args[0].length ? args[0] : defaultLocale;
  methods.forEach(function(name, i) {
    equal(date[name].apply(date, args), nativeMethods[i].call(date, locale, args[1]));
  });
  const expected = new nativeFormatter(locale, args[1]).format(date);
  const formatter = new Intl.DateTimeFormat(...args);
  equal(formatter.format(date), expected);
  equal(Intl.DateTimeFormat(...args).format(date), expected);
  equal(formatter instanceof Intl.DateTimeFormat, true);
  equal(formatter.constructor, Intl.DateTimeFormat);
}
equal(Intl.DateTimeFormat.supportedLocalesOf('en-US')[0], 'en-US');
function thrownBy(fn) {
  try { fn(); } catch (error) { return error; }
  throw new Error('Expected a locale error');
}
const sentinel = new Error('locale access failed');
for (const format of [locales => date.toLocaleString(locales), locales => new Intl.DateTimeFormat(locales)]) {
  equal(thrownBy(() => format('invalid_locale')) instanceof RangeError, true);
  equal(thrownBy(() => format(['invalid_locale'])) instanceof RangeError, true);
  equal(thrownBy(() => format({get length() { throw sentinel; }})), sentinel);
  equal(thrownBy(() => format({length: 1, get 0() { throw sentinel; }})), sentinel);
}
print('Windows Hermes date formatting passed');
'@
# A native access violation must fail the test without killing the runner.
$source = Get-Content -Raw -LiteralPath $runtime
foreach ($renderer in "{regionalLocale() { return 'de-DE_phoneb'; }}", "{regionalLocale() { return ''; }}", 'null') {
    $code = "'use strict';", "const nativeRenderer = $renderer;", $setup, $source, $tests -join "`n"
    $code | & $Hermes -
    if ($LASTEXITCODE -ne 0) { throw "Hermes failed with exit code $LASTEXITCODE." }
}
