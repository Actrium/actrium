param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$directory = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric/Composition/TextInput'
$shadow = Get-Content -Raw -LiteralPath (Join-Path $directory 'WindowsTextInputShadowNode.cpp')
$view = Get-Content -Raw -LiteralPath (Join-Path $directory 'WindowsTextInputComponentView.cpp')
$measure = [regex]::Match($shadow, '(?s)Size WindowsTextInputShadowNode::measureContent\(.*?(AttributedString attributedString = .*?)TextLayoutContext textLayoutContext;')
if (!$measure.Success -or !$measure.Value.Contains('attributedString.prependFragment')) {
    throw 'Expected the original single-line text measurement path.'
}

# Exercise the actual scroll correction between activation and the first draw of the resized surface.
$activation = [regex]::Match($view, '(?s)OnTxInPlaceActivate\(&rc\)\);(.*?)LRESULT lresult;')
if (!$activation.Success -or !$activation.Groups[1].Value.Contains('TxGetVScroll')) {
    throw 'TextInput does not check scroll bounds after resizing.'
}
$fixture = @'
#include <algorithm>
#include <cassert>
#include <string>

// Run the RNW measurement input assembly with plain text in place of styled fragments.
struct TextAttributes {
  int backgroundColor;
  static TextAttributes defaultTextAttributes() { return {}; }
  void apply(TextAttributes) {}
};
struct AttributedString {
  struct Fragment { std::string string; TextAttributes textAttributes; int parentShadowView; };
  std::string text;
  bool isEmpty() const { return text.empty(); }
  void prependFragment(Fragment fragment) { text.insert(0, fragment.string); }
};
struct Input {
  bool multiline;
  std::string text;
  TextAttributes textAttributes{};
  const Input& getConcreteProps() const { return *this; }
  int clearColor() { return 0; }
  int ShadowView(const Input&) { return 0; }
  AttributedString getMostRecentAttributedString(int) { return {text}; }
  AttributedString getPlaceholderAttributedString(int) { return {"placeholder"}; }
  std::string measure(int layoutContext = 0) {
    @MEASURE@
    return attributedString.text;
  }
};
using LONG = long;
using BOOL = int;
using LPARAM = long long;
struct POINT { LONG x, y; };
enum { EM_GETSCROLLPOS, EM_SETSCROLLPOS };
namespace winrt { void check_hresult(int result) { assert(result == 0); } }
struct Services {
  LONG height, page, offset;
  int writes = 0;
  int reads = 0;
  int TxGetVScroll(LONG* min, LONG* max, LONG* pos, LONG* size, BOOL* enabled) {
    ++reads;
    *min = 0; *max = height; *pos = offset; *size = page; *enabled = height > page;
    return 0;
  }
  int TxSendMessage(int message, int, LPARAM param, void*) {
    auto& point = *reinterpret_cast<POINT*>(param);
    if (message == EM_GETSCROLLPOS) point = {12, offset};
    else { assert(message == EM_SETSCROLLPOS && point.x == 12); offset = point.y; ++writes; }
    return 0;
  }
};
void verify(bool m_multiline, LONG height, LONG page, LONG offset, LONG expected) {
  Services services{height, page, offset};
  auto m_textServices = &services;
  @CORRECTION@
  assert(services.reads == int(m_multiline));
  assert(services.offset == expected && services.writes == (offset != expected));
}
int main() {
  assert((Input{true, "a\nb\nc\nd"}.measure() == "a\nb\nc\nd"));
  assert((Input{true, ""}.measure() == "placeholder"));
  assert((Input{false, "x"}.measure() == "xx")); // Preserve RNW 0.81.4 single-line sizing.
  verify(true, 80, 100, 60, 0);
  verify(true, 160, 120, 140, 40);
  verify(true, 160, 120, 40, 40);
  verify(true, 300, 120, 35, 35);
  verify(false, 160, 120, 140, 140);
}
'@
$work = New-Item -ItemType Directory -Force -Path (Join-Path $PSScriptRoot '../../../target/windows-text-input-layout')
Push-Location -LiteralPath $work.FullName
try {
    $fixture.Replace('@MEASURE@', $measure.Groups[1].Value).Replace('@CORRECTION@', $activation.Groups[1].Value) |
        Set-Content -LiteralPath 'Layout.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 Layout.cpp /Fe:Layout.exe
    if ($LASTEXITCODE) { throw "TextInput layout regression compilation failed ($LASTEXITCODE)." }
    & .\Layout.exe
    if ($LASTEXITCODE) { throw "TextInput layout regression failed ($LASTEXITCODE)." }
    Write-Output 'RNW TextInput measurement and scroll bounds passed.'
}
finally { Pop-Location }
