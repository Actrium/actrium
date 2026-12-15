param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$source = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric/Composition/ScrollViewComponentView.cpp'
$callbacks = [regex]::Matches([IO.File]::ReadAllText((Resolve-Path -LiteralPath $source).Path),
    '(?ms)^void ScrollViewComponentView::updateStateWithContentOffset\(\) noexcept \{.*?^\}')
if ($callbacks.Count -ne 1) { throw 'Expected one RNW scroll state callback.' }

# Compile the native callback used by Fabric's measurement path.
$fixture = @'
#include <cstdio>
#include <memory>

struct Point { float x, y; };
struct ScrollState {
  struct Data { Point contentOffset{}; };
  Data data;
  void updateState(auto update) { data = *update(data); }
};
namespace facebook::react {
struct ScrollViewShadowNode { using ConcreteState = ScrollState; };
}

struct ScrollVisual {
  Point position;
  Point ScrollPosition() const { return position; }
};
struct Scrollbar {
  Point offset{};
  void ContentOffset(Point position) { offset = position; }
};
struct ScrollViewComponentView {
  ScrollVisual m_scrollVisual;
  Scrollbar* m_verticalScrollbarComponent;
  Scrollbar* m_horizontalScrollbarComponent;
  ScrollState* m_state;
  struct { float pointScaleFactor; } m_layoutMetrics;
  void updateStateWithContentOffset() noexcept;
};

@CALLBACK@

bool verify(float scale, Point pixels, Point expected) {
  ScrollState state;
  Scrollbar vertical, horizontal;
  ScrollViewComponentView view{{pixels}, &vertical, &horizontal, &state, {scale}};
  view.updateStateWithContentOffset();

  const auto offset = state.data.contentOffset;
  if (offset.x != expected.x || offset.y != expected.y) {
    std::fprintf(stderr, "Scale %.2f: layout scroll offset (%.1f, %.1f), expected (%.1f, %.1f)\n",
        scale, offset.x, offset.y, expected.x, expected.y);
    return false;
  }
  if (vertical.offset.y != pixels.y || horizontal.offset.x != pixels.x) {
    std::fprintf(stderr, "Scale %.2f: native scrollbar offsets must stay in pixels\n", scale);
    return false;
  }
  return true;
}

int main() {
  return verify(1.0f, {90, 300}, {90, 300}) &&
      verify(1.5f, {0, 0}, {0, 0}) &&
      verify(1.5f, {90, 300}, {60, 200}) ? 0 : 1;
}
'@

$work = (New-Item -Path (Join-Path $repo 'target/windows-rnw-scroll-offset-check') -ItemType Directory -Force).FullName
Push-Location -LiteralPath $work
try {
    $fixture.Replace('@CALLBACK@', $callbacks[0].Value) |
        Set-Content -LiteralPath 'ScrollViewOffset.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 ScrollViewOffset.cpp /Fe:ScrollViewOffset.exe
    if ($LASTEXITCODE) { throw "Could not compile the RNW scroll offset regression ($LASTEXITCODE)." }
    & .\ScrollViewOffset.exe
    if ($LASTEXITCODE) { throw "RNW scroll offset regression failed ($LASTEXITCODE)." }
    Write-Output 'RNW scroll offsets passed at 100% and 150% DPI.'
}
finally {
    Pop-Location
}
