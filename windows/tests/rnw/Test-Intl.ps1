param([Parameter(Mandatory)][string] $Hermes)

$ErrorActionPreference = 'Stop'
$runtime = Join-Path $PSScriptRoot '../../rnw/intl-runtime.js'
$setup = @'
function require(name) {
  if (name !== 'react-native') throw new Error(name);
  return {TurboModuleRegistry: {getEnforcing: function(name) {
    if (name !== 'ActriumRenderer') throw new Error(name);
    return {regionalLocale: function() { return 'de-DE'; }};
  }}};
}
const nativeFormatter = Intl.DateTimeFormat;
const date = new Date(1797486000000);
const methods = ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString'];
const nativeMethods = methods.map(function(name) { return Date.prototype[name]; });
'@
$tests = @'
function equal(actual, expected) {
  if (actual !== expected) throw new Error(String(actual) + ' != ' + expected);
}
function Derived() {}
Derived.prototype = Object.create(Intl.DateTimeFormat.prototype);
equal(Reflect.construct(Intl.DateTimeFormat, [], Derived) instanceof Derived, true);
equal(new Date(NaN).toLocaleString(), 'Invalid Date');
const options = {timeZone: 'UTC'};
for (const args of [[], [undefined, options], [[], options], [{}, options], ['en-US', options], [['en-US'], options]]) {
  const locale = args[0] && args[0].length ? args[0] : 'de-DE';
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
for (const fn of [function() { date.toLocaleString('invalid_locale'); },
                  function() { new Intl.DateTimeFormat('invalid_locale'); }]) {
  let error;
  try { fn(); } catch (e) { error = e; }
  equal(error instanceof RangeError, true);
}
print('Windows Hermes date formatting passed');
'@
# A native access violation must fail the test without killing the runner.
$code = $setup, (Get-Content -Raw -LiteralPath $runtime), $tests -join "`n"
$code | & $Hermes -
if ($LASTEXITCODE -ne 0) { throw "Hermes failed with exit code $LASTEXITCODE." }
