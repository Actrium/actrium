param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$fabric = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric'
$layout = Get-Content -Raw -LiteralPath (Join-Path $fabric 'platform/react/renderer/textlayoutmanager/WindowsTextLayoutManager.cpp')
$drawing = Get-Content -Raw -LiteralPath (Join-Path $fabric 'Composition/TextDrawing.cpp')
$paragraph = Get-Content -Raw -LiteralPath (Join-Path $fabric 'Composition/ParagraphComponentView.cpp')

# Compile the fragment length expressions used for font weight, color and both hit tests.
function Get-RangeCode([string] $source) {
    $code = [regex]::Match($source, '(?m)^ +(?:unsigned int )?length = [^;]+;\s+DWRITE_TEXT_RANGE range = \{position, length\};')
    if (!$code.Success) { throw 'Missing DirectWrite fragment range.' }
    return $code.Value
}
$helper = [regex]::Match($layout, '(?ms)^uint32_t WindowsTextLayoutManager::GetFragmentLength\(.*?^\}').Value
$hits = [regex]::Matches($paragraph, '(?ms)^      for \([^\n]+ : m_attributedStringBox.getValue\(\).getFragments\(\)\) \{\r?\n(.*?)^      \}')
if ($hits.Count -ne 2) { throw 'Expected pointer and selection hit tests.' }
$pointer = $hits[0].Groups[1].Value -replace '(?s)return std::static_pointer_cast<.*?;', 'return index;'
$selectable = $hits[1].Groups[1].Value

$fixture = @"
#include <windows.h>
#include <dwrite.h>
#include <winrt/base.h>
#include <cstdio>
#include <string>
#include <vector>

namespace facebook::react {
struct AttributedString {
  struct Fragment {
    std::string string;
    struct { const wchar_t *textTransform = nullptr; } textAttributes;
  };
};
struct WindowsTextLayoutManager {
  static uint32_t GetFragmentLength(const AttributedString::Fragment &fragment);
  static DWRITE_TEXT_RANGE layoutRange(const AttributedString::Fragment &fragment, UINT32 position);
};
winrt::hstring GetFragmentText(const AttributedString::Fragment &fragment) {
  return winrt::hstring{fragment.textAttributes.textTransform};
}
$helper
DWRITE_TEXT_RANGE WindowsTextLayoutManager::layoutRange(const AttributedString::Fragment &fragment, UINT32 position) {
  $(Get-RangeCode $layout)
  return range;
}
}
using namespace facebook::react;
using Fragments = std::vector<AttributedString::Fragment>;
constexpr auto layoutRange = WindowsTextLayoutManager::layoutRange;
DWRITE_TEXT_RANGE paintRange(const AttributedString::Fragment &fragment, UINT32 position) {
  UINT32 length;
  $(Get-RangeCode $drawing)
  return range;
}
int hit(const Fragments &fragments, uint32_t textPosition) {
  int index = 0;
  for (const auto &fragment : fragments) {
    $pointer
    ++index;
  }
  return -1;
}
bool selectable(const Fragments &fragments, uint32_t textPosition) {
  for (const auto &fragment : fragments) {
    $selectable
  }
  return false;
}
bool verify(const char *prefix, UINT32 start, const char *link, UINT32 size) {
  Fragments fragments{{prefix}, {link}, {"!"}};
  const auto font = layoutRange(fragments[1], layoutRange(fragments[0], 0).length);
  const auto ink = paintRange(fragments[1], paintRange(fragments[0], 0).length);
  const auto end = start + size;
  if (font.startPosition == start && ink.startPosition == start && font.length == size && ink.length == size &&
      (!start || hit(fragments, start - 1) == 0) && hit(fragments, start) == 1 &&
      hit(fragments, end - 1) == 1 && hit(fragments, end) == 2 &&
      selectable(fragments, end) && !selectable(fragments, end + 1)) return true;
  std::fprintf(stderr, "Expected start/length %u/%u, got font %u/%u, paint %u/%u, first hit %d\n",
      start, size, font.startPosition, font.length, ink.startPosition, ink.length, hit(fragments, start));
  return false;
}
int main() {
  const char *url = "http://localhost:5000";
  bool ok = verify("\u7136\u540E\u6253\u5F00\u6D4F\u89C8\u5668\u8BBF\u95EE ", 10, url, 21);
  ok &= verify("Visit ", 6, url, 21);
  ok &= verify("A\U0001F600\u4E2D", 4, "\u6587\U0001F680", 3);
  ok &= verify("\uFFFC", 1, url, 21);
  ok &= verify("", 0, "e\u0301", 2);
  ok &= paintRange({"x", {L"XX"}}, 0).length == 2;
  return ok ? 0 : 1;
}
"@

$work = New-Item -ItemType Directory -Force -Path (Join-Path $repo 'target/windows-rnw-fragment-ranges-check')
Push-Location -LiteralPath $work.FullName
try {
    $fixture | Set-Content -LiteralPath 'FragmentRanges.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 /utf-8 FragmentRanges.cpp windowsapp.lib /Fe:FragmentRanges.exe
    if ($LASTEXITCODE) { throw "Could not compile the RNW fragment regression ($LASTEXITCODE)." }
    & .\FragmentRanges.exe
    if ($LASTEXITCODE) { throw "RNW fragment ranges failed ($LASTEXITCODE)." }
    Write-Output 'RNW font, paint, pointer and selection ranges passed.'
}
finally {
    Pop-Location
}
