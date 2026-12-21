$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$helper = Get-Content -Raw -LiteralPath (Join-Path $repo 'windows/rnw/native/Helper.cpp')
$restore = [regex]::Matches($helper, '(?ms)^  void RestoreFocus\(\) const \{.*?^  \}')
if ($restore.Count -ne 1) { throw 'Expected one Helper focus restore handler.' }

# Run the actual focus handler with a controlled input queue. NavigateFocus itself
# can take keyboard focus, so a late request must be rejected before either call.
$fixture = @'
#include <cstdio>
namespace rn {
enum class FocusNavigationReason { Restore };
struct FocusNavigationRequest { FocusNavigationReason reason; };
}
using HWND = int;
constexpr int GA_ROOT = 2;
constexpr HWND root = 1, panel = 2, surface = 3, address = 4;
HWND foreground = root, focus = panel, parent = panel;
bool enabled = true, visible = true, modal = false, redirected = false;
HWND GetParent(HWND h) { return h == surface ? parent : 0; }
HWND GetAncestor(HWND h, int mode) { return h && mode == GA_ROOT ? root : 0; }
HWND GetForegroundWindow() { return foreground; }
HWND GetFocus() { return focus; }
bool IsWindowVisible(HWND h) { return h == surface && visible; }
bool IsWindowEnabled(HWND h) { return h == panel ? enabled : h == root && !modal; }

struct View {
  HWND window = surface;
  struct Island {
    mutable int restores = 0;
    void NavigateFocus(rn::FocusNavigationRequest) const {
      ++restores;
      if (redirected) focus = address;
    }
  } island;
  mutable int transfers = 0;
  void Focus() const { ++transfers; }
@RESTORE@
};

int main() {
  View view;
  view.RestoreFocus();
  if (view.island.restores != 1 || view.transfers != 1) return 1;
  focus = address;
  view.RestoreFocus();
  focus = panel;
  foreground = 0;
  view.RestoreFocus();
  foreground = root;
  modal = true;
  view.RestoreFocus();
  modal = false;
  enabled = false;
  view.RestoreFocus();
  enabled = true;
  visible = false;
  view.RestoreFocus();
  visible = true;
  parent = focus = 0;
  view.RestoreFocus();
  if (view.island.restores != 1 || view.transfers != 1) {
    std::fprintf(stderr, "A stale request reached the island or transferred keyboard focus.\n");
    return 2;
  }
  parent = focus = panel;
  redirected = true;
  view.RestoreFocus();
  if (view.island.restores != 2 || view.transfers != 1) return 3;
}
'@
$work = New-Item -Path (Join-Path $repo 'target/windows-rnw-focus-request') -ItemType Directory -Force
Push-Location -LiteralPath $work.FullName
try {
    $fixture.Replace('@RESTORE@', $restore[0].Value) | Set-Content -LiteralPath 'FocusRequest.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 FocusRequest.cpp /Fe:FocusRequest.exe
    if ($LASTEXITCODE) { throw "Could not compile the RNW focus regression ($LASTEXITCODE)." }
    & .\FocusRequest.exe
    if ($LASTEXITCODE) { throw "RNW focus regression failed ($LASTEXITCODE)." }
    Write-Output 'RNW delivered only the active foreground focus request.'
}
finally { Pop-Location }
