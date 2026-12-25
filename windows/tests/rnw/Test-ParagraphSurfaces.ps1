param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$file = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric/Composition/ParagraphComponentView.cpp'
$source = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $file).Path)
$tiles = [regex]::Match($source, '(?ms)^static void forEachParagraphTile\(.*?^\}')
if (!$tiles.Success) { throw 'RNW still allocates a single drawing surface for the entire paragraph.' }

$drawing = [regex]::Match($source, '(?ms)^void ParagraphComponentView::DrawSurface\(.*?^\}').Value
$coordinates = $drawing -split '\r?\n' | Where-Object { $_ -match '^\s*(offset\.[xy] -= |const float textOffset[XY] = )' }
if ($coordinates.Count -ne 4) { throw 'Expected a tile origin and two text coordinates in the RNW drawing path.' }

# Use the actual Fabric pixel offsets. BeginDraw can return a non-zero atlas offset.
$fixture = @"
#include <algorithm>
#include <cassert>
#include <initializer_list>

$($tiles.Value)

void check(int width, int height, float scale = 1.0f) {
  int x = 0, y = 0, count = 0;
  forEachParagraphTile(width, height, [&](int left, int top, int w, int h) {
    assert(left == x && top == y);
    assert(w > 0 && w <= 8192 && h > 0 && h <= 8192);
    assert(left + w <= width && top + h <= height);
    struct { int x, y; } origin{left, top}, offset{31, 47};
    struct {
      float pointScaleFactor;
      struct { float left, top; } contentInsets;
    } m_layoutMetrics{scale, {7, 11}};
    $($coordinates -join "`n")
    assert(textOffsetX + left == 31 + 7 * scale);
    assert(textOffsetY + top == 47 + 11 * scale);
    ++count;
    x += w;
    if (x == width) {
      x = 0;
      y += h;
    }
  });
  assert(x == 0 && y == height);
  assert(count == ((width + 8191) / 8192) * ((height + 8191) / 8192));
}

int main() {
  for (int height : {1, 8191, 8192, 8193, 16384, 16385, 65537}) {
    for (int width : {1, 620, 8192, 8193, 17000}) check(width, height);
  }
  for (float scale : {1.0f, 1.25f, 1.5f, 2.0f}) {
    for (int lines : {1, 609, 700, 886}) check(int(620 * scale), int(lines * 24 * scale), scale);
  }
}
"@

$work = New-Item -ItemType Directory -Force -Path (Join-Path $repo 'target/windows-rnw-paragraph-surfaces-check')
Push-Location -LiteralPath $work.FullName
try {
    $fixture | Set-Content -LiteralPath 'ParagraphSurfaces.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 ParagraphSurfaces.cpp /Fe:ParagraphSurfaces.exe
    if ($LASTEXITCODE) { throw "Could not compile the paragraph surface regression ($LASTEXITCODE)." }
    & .\ParagraphSurfaces.exe
    if ($LASTEXITCODE) { throw "Paragraph surface regression failed ($LASTEXITCODE)." }
    Write-Output 'RNW paragraph tile coverage and text origins passed at 100%, 125%, 150% and 200% DPI.'
}
finally {
    Pop-Location
}
