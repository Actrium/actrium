param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$fabric = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric'
function Read-FocusMethod([string] $file, [string] $signature) {
    $source = Get-Content -LiteralPath (Join-Path $fabric $file) -Raw
    $matches = [regex]::Matches($source, '(?ms)^' + [regex]::Escape($signature) + '\(.*?^\}')
    if ($matches.Count -ne 1) { throw "Expected one $signature in $file." }
    return $matches[0].Value
}

# Exercise the patched detach and restore methods with an unrelated sibling
# that would receive focus if the old parent were used as a navigation target.
$fixture = @'
#include <initializer_list>
struct RootComponentView;
struct ComponentView;
namespace winrt::Microsoft::ReactNative {
enum class FocusNavigationDirection { None, First, Last };
enum class FocusNavigationReason { Restore, First, Last };
struct FocusNavigationRequest {
  FocusNavigationReason reason;
  FocusNavigationReason Reason() const { return reason; }
};
namespace implementation { using ComponentView = ::ComponentView; }
struct ComponentView {
  ::ComponentView* ptr{};
  ComponentView(::ComponentView* value = nullptr) : ptr(value) {}
  operator bool() const { return ptr != nullptr; }
  bool operator==(const ComponentView&) const = default;
  bool operator==(const ::ComponentView& other) const { return ptr == &other; }
  int Tag() const { return 1; }
};
}
namespace winrt {
template<class T> T* get_self(Microsoft::ReactNative::ComponentView view) { return view.ptr; }
}
using Handle = winrt::Microsoft::ReactNative::ComponentView;
using Direction = winrt::Microsoft::ReactNative::FocusNavigationDirection;
using Request = winrt::Microsoft::ReactNative::FocusNavigationRequest;
namespace Microsoft::ReactNative {
struct ReactTaggedView {
  Handle value;
  Handle view() const { return value; }
  int Tag() const { return value.Tag(); }
};
}
struct ComponentView {
  RootComponentView* m_rootView;
  Handle m_parent;
  RootComponentView* rootComponentView() { return m_rootView; }
  bool focusable() { return true; }
  bool isMounted() { return m_rootView != nullptr; }
  int theme() { return 0; }
  void theme(int) {}
  void parent(const Handle&) noexcept;
};
struct RootComponentView {
  Handle m_focusedComponent, first, last;
  Direction direction{Direction::None};
  Microsoft::ReactNative::ReactTaggedView m_suspendedFocus;
  bool m_focusVisible{};
  Handle GetFocusedComponent() { return m_focusedComponent; }
  void SetFocusedComponent(Handle target, Direction) { m_focusedComponent = target; }
  void TrySetFocusedComponent(Handle target, Direction move, bool visible = false) {
    direction = move;
    m_focusedComponent = target.ptr && target.ptr->m_parent ? target : first;
    m_focusVisible = visible;
  }
  void SuspendFocus() noexcept;
  bool RestoreFocus() noexcept;
  bool NavigateFocus(const Request&) noexcept;
};
namespace FocusManager {
Handle FindFirstFocusableElement(RootComponentView& root) { return root.first; }
Handle FindLastFocusableElement(RootComponentView& root) { return root.last; }
}
@PARENT@
@SUSPEND@
@RESTORE@
@NAVIGATE@
int main() {
  using Reason = winrt::Microsoft::ReactNative::FocusNavigationReason;
  RootComponentView root{};
  ComponentView group{&root}, button{&root, {&group}}, field{&root, {&group}};
  root.first = {&button};
  root.last = {&field};
  if (root.NavigateFocus({Reason::Restore}) || root.m_focusedComponent) return 5;
  if (!root.NavigateFocus({Reason::First}) || !(root.m_focusedComponent == button) ||
      root.direction != Direction::First) return 6;
  root.SetFocusedComponent(nullptr, Direction::None);
  if (!root.NavigateFocus({Reason::Last}) || !(root.m_focusedComponent == field) ||
      root.direction != Direction::Last) return 7;
  for (bool keyboard : {false, true}) {
    root.m_focusVisible = keyboard;
    root.SuspendFocus();
    if (root.m_focusedComponent) return 1;
    if (!root.NavigateFocus({Reason::Restore}) || !(root.m_focusedComponent == field) ||
        root.direction != Direction::None || root.m_focusVisible != keyboard) return 2;
  }
  field.parent({});
  if (root.m_focusedComponent) return 3;
  root.m_focusedComponent = {&button};
  root.SuspendFocus();
  button.parent({});
  if (root.NavigateFocus({Reason::Restore}) || root.m_focusedComponent) return 4;
}
'@
$fixture = $fixture.Replace('@PARENT@', (Read-FocusMethod 'ComponentView.cpp' 'void ComponentView::parent'))
$root = 'Composition/RootComponentView.cpp'
$fixture = $fixture.Replace('@SUSPEND@', (Read-FocusMethod $root 'void RootComponentView::SuspendFocus'))
$fixture = $fixture.Replace('@RESTORE@', (Read-FocusMethod $root 'bool RootComponentView::RestoreFocus'))
$fixture = $fixture.Replace('@NAVIGATE@', (Read-FocusMethod $root 'bool RootComponentView::NavigateFocus'))
$work = New-Item -ItemType Directory -Force (Join-Path $PSScriptRoot '../../../target/windows-component-focus')
Push-Location $work.FullName
try {
    $fixture | Set-Content -LiteralPath 'Focus.cpp' -Encoding utf8
    & cl.exe /nologo /EHsc /std:c++20 Focus.cpp /Fe:Focus.exe
    if ($LASTEXITCODE) { throw "Focus test compilation failed ($LASTEXITCODE)." }
    & .\Focus.exe
    if ($LASTEXITCODE) { throw "Focus test failed ($LASTEXITCODE)." }
    Write-Output 'RNW component removal, focus restoration and forward/backward entry passed.'
}
finally { Pop-Location }
