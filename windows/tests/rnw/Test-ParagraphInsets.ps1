param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$composition = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric/Composition'

# Compile both sides of the handoff from the paragraph surface to RenderText.
function Get-OffsetCode([string] $file, [string] $name) {
    $lines = Get-Content -LiteralPath (Join-Path $composition $file) |
        Where-Object { $_ -match "^\s*(const )?float ${name}[XY] = " }
    if ($lines.Count -ne 2) { throw "Expected two $name coordinates in $file." }
    return $lines -join "`n"
}

$paragraph = Get-OffsetCode 'ParagraphComponentView.cpp' 'textOffset'
$drawing = Get-OffsetCode 'TextDrawing.cpp' 'offset'
$fixture = @"
#include <cstdio>
#include <initializer_list>

struct Point { float x, y; };

bool verify(float pointScaleFactor, float left, float top) {
  struct {
    float pointScaleFactor;
    struct { float left, top; } contentInsets;
  } m_layoutMetrics{pointScaleFactor, {left, top}};
  Point origin{60, 30};
  Point offset = origin;
  $paragraph
  offset = {textOffsetX, textOffsetY};
  $drawing
  if (offsetX == origin.x / pointScaleFactor + left && offsetY == origin.y / pointScaleFactor + top)
    return true;
  std::fprintf(stderr, "Scale %.2f: got insets (%.2f, %.2f), expected (%.2f, %.2f)\n",
      pointScaleFactor, offsetX - origin.x / pointScaleFactor, offsetY - origin.y / pointScaleFactor, left, top);
  return false;
}

int main() {
  for (float scale : {1.0f, 1.5f, 1.25f, 2.0f}) {
    if (!verify(scale, 15, 7) || !verify(scale, 12, 6) || !verify(scale, 0, 0)) return 1;
  }
}
"@

$work = New-Item -Path (Join-Path $repo 'target/windows-rnw-paragraph-insets-check') -ItemType Directory -Force
Push-Location -LiteralPath $work.FullName
try {
    $fixture | Set-Content -LiteralPath 'ParagraphInsets.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 ParagraphInsets.cpp /Fe:ParagraphInsets.exe
    if ($LASTEXITCODE) { throw "Could not compile the RNW paragraph inset regression ($LASTEXITCODE)." }
    & .\ParagraphInsets.exe
    if ($LASTEXITCODE) { throw "RNW paragraph inset regression failed ($LASTEXITCODE)." }
    Write-Output 'RNW paragraph insets passed at 100%, 125%, 150% and 200% DPI.'
}
finally {
    Pop-Location
}
