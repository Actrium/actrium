param([Parameter(Mandatory)] [string] $RnwSource)

$ErrorActionPreference = 'Stop'
$fabric = Join-Path $RnwSource 'Microsoft.ReactNative/Fabric'
function Read-FocusMethod([string] $file, [string] $signature) {
    $source = Get-Content -LiteralPath (Join-Path $fabric $file) -Raw
    $matches = [regex]::Matches($source, '(?ms)^' + [regex]::Escape($signature) + '\(.*?^\}')
    if ($matches.Count -ne 1) { throw "Expected one $signature in $file." }
    return $matches[0].Value
}

# Compile the real RNW focus path. Substitute the view tree, event sinks and compositor.
$fixture = @'
#include <cassert>
#include <initializer_list>
#include <string_view>
#define Assert assert
constexpr float FOCUS_VISUAL_WIDTH = 2;
namespace facebook::react {
template<class T> struct RectangleEdges { T left{}, top{}, right{}, bottom{}; };
struct Rect {
  struct { float x{}, y{}; } origin;
  struct { float width{}, height{}; } size;
  float getMaxX() const { return origin.x + size.width; }
  float getMaxY() const { return origin.y + size.height; }
};
struct LayoutMetrics { Rect frame; float pointScaleFactor{1}; };
}
struct RootComponentView;
struct ComponentView;
namespace winrt::Microsoft::ReactNative {
enum class FocusNavigationDirection { None, First, Last, Next, Previous };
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
  template<class T> T* try_as() const { return ptr; }
};
namespace implementation {
struct FocusEvent {
  using View = ::winrt::Microsoft::ReactNative::ComponentView;
  View next;
  FocusEvent(View, FocusNavigationDirection, View, View target) : next(target) {}
  auto NewFocusedComponent() const { return next; }
};
using LosingFocusEventArgs = FocusEvent;
using GettingFocusEventArgs = FocusEvent;
struct LostFocusEventArgs { FocusEvent::View view; };
struct GotFocusEventArgs { FocusEvent::View view; FocusNavigationDirection direction; };
struct ReactNativeIsland { void TrySetFocus() {} };
}
}
namespace winrt {
template<class T> T* get_self(Microsoft::ReactNative::ComponentView view) { return view.ptr; }
template<class T> T* get_self(T* ptr) { return ptr; }
template<class T, class... Args> T make(Args... args) { return T(args...); }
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
struct Surface {
  struct Size2 { float width, height; } size;
  struct Offset3 { float x, y, z; } offset;
  Surface& RootVisual() { return *this; }
  void Size(Size2 value) { size = value; }
  void Offset(Offset3 value) { offset = value; }
  void markNeedsUpdate() {}
};
struct FocusVisual {
  ComponentView* m_focusVisualComponent;
  Surface *m_focusOuterPrimitive, *m_focusInnerPrimitive;
};
struct ComponentView {
  RootComponentView* m_rootView;
  Handle m_parent;
  FocusVisual* m_focusPrimitive{};
  void updateFocusLayoutMetrics() noexcept;
  RootComponentView* rootComponentView() { return m_rootView; }
  bool enabled{true}, enableFocusRing{true};
  std::string_view role{"button"};
  facebook::react::LayoutMetrics m_layoutMetrics{};
  ComponentView* m_componentHostingFocusVisual{};
  int received{};
  Direction direction{};
  bool focusable() { return enabled; }
  void onLosingFocus(auto) {}
  void onGettingFocus(auto) {}
  void onLostFocus(auto) { m_componentHostingFocusVisual = nullptr; }
  void onGotFocus(auto args);
  auto viewProps() { return this; }
  auto get_strong() { return this; }
  auto DefaultControlType() const { return role; }
  auto focusVisualRoot(const facebook::react::Rect&) { return this; }
  void hostFocusVisual(bool show, ComponentView* view) { view->m_componentHostingFocusVisual = show ? this : nullptr; }
  bool visible() const { return m_componentHostingFocusVisual != nullptr; }
  void UpdateFocusVisual(bool) noexcept;
  facebook::react::RectangleEdges<bool> focusNudges() const noexcept;
  facebook::react::LayoutMetrics focusLayoutMetricsNoNudge(bool) const noexcept;
  facebook::react::LayoutMetrics focusLayoutMetrics(bool) const noexcept;
  bool isMounted() { return m_rootView != nullptr; }
  int theme() { return 0; }
  void theme(int) {}
  void parent(const Handle&) noexcept;
};
struct RootComponentView {
  Handle m_focusedComponent, first, last;
  struct { winrt::Microsoft::ReactNative::implementation::ReactNativeIsland* get() { return nullptr; } } m_wkRootView;
  Microsoft::ReactNative::ReactTaggedView m_suspendedFocus;
  bool m_focusVisible{};
  Handle GetFocusedComponent() { return m_focusedComponent; }
  void SetFocusedComponent(const Handle&, Direction) noexcept;
  bool TrySetFocusedComponent(const Handle&, Direction, bool = false) noexcept;
  void SetFocusVisible(bool) noexcept;
  void SuspendFocus() noexcept;
  bool RestoreFocus() noexcept;
  bool NavigateFocus(const Request&) noexcept;
};
void ComponentView::onGotFocus(auto args) {
  ++received;
  direction = args.direction;
  UpdateFocusVisual(m_rootView->m_focusVisible);
}
namespace FocusManager {
Handle FindFirstFocusableElement(RootComponentView& root) { return root.first; }
Handle FindLastFocusableElement(RootComponentView& root) { return root.last; }
Handle FindFirstFocusableElement(Handle) { return nullptr; }
Handle FindLastFocusableElement(Handle) { return nullptr; }
}
using HRESULT = int;
constexpr HRESULT S_OK = 0, E_FAIL = -1, UIA_E_ELEMENTNOTAVAILABLE = -2;
@PARENT@
@VISUAL@
@NUDGES@
@RAW_METRICS@
@METRICS@
@LAYOUT@
@SET@
@VISIBLE@
@TRY@
@UIA@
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
      button.direction != Direction::First || !button.visible()) return 6;
  Surface outer{}, inner{};
  FocusVisual visual{&button, &outer, &inner};
  group.m_focusPrimitive = &visual;
  button.m_layoutMetrics.frame.size = {32, 24};
  for (float scale : {1.f, 1.25f, 1.5f, 2.f}) {
    button.m_layoutMetrics.pointScaleFactor = scale;
    group.updateFocusLayoutMetrics();
    if (outer.offset.x || outer.offset.y || outer.size.width != 32 * scale || outer.size.height != 24 * scale ||
        inner.offset.x != 2 * scale || inner.offset.y != 2 * scale ||
        inner.size.width != 28 * scale || inner.size.height != 20 * scale) return 14;
  }
  root.SetFocusVisible(false);
  if (button.visible()) return 8;
  Microsoft::ReactNative::ReactTaggedView same{root.first};
  if (UiaSetFocusHelper(same) != S_OK || !button.visible() || button.received != 1) return 9;
  root.SetFocusVisible(false);
  if (!root.TrySetFocusedComponent(root.first, Direction::Next) || !button.visible() || button.received != 1) return 10;
  group.enabled = false;
  if (root.TrySetFocusedComponent({&group}, Direction::None) || !(root.m_focusedComponent == button)) return 11;
  if (!root.TrySetFocusedComponent({&group}, Direction::None, true) || root.m_focusedComponent) return 12;
  root.SetFocusedComponent(nullptr, Direction::None);
  if (!root.NavigateFocus({Reason::Last}) || !(root.m_focusedComponent == field) ||
      field.direction != Direction::Last || !field.visible()) return 7;
  for (bool keyboard : {false, true}) {
    root.SetFocusVisible(keyboard);
    root.SuspendFocus();
    if (root.m_focusedComponent) return 1;
    if (!root.NavigateFocus({Reason::Restore}) || !(root.m_focusedComponent == field) ||
        field.direction != Direction::None || field.visible() != keyboard) return 2;
  }
  field.parent({});
  if (root.m_focusedComponent) return 3;
  root.TrySetFocusedComponent({&button}, Direction::None);
  if (button.visible()) return 13;
  root.SuspendFocus();
  button.enabled = false;
  if (root.NavigateFocus({Reason::Restore}) || root.m_focusedComponent) return 15;
  button.enabled = true;
  root.TrySetFocusedComponent({&button}, Direction::None);
  root.SuspendFocus();
  button.parent({});
  if (root.NavigateFocus({Reason::Restore}) || root.m_focusedComponent) return 4;
  field.role = "textinput";
  field.UpdateFocusVisual(false);
  if (!field.visible()) return 15;
}
'@
$fixture = $fixture.Replace('@PARENT@', (Read-FocusMethod 'ComponentView.cpp' 'void ComponentView::parent'))
$visual = 'Composition/CompositionViewComponentView.cpp'
$fixture = $fixture.Replace('@LAYOUT@', (Read-FocusMethod $visual 'void ComponentView::updateFocusLayoutMetrics'))
$fixture = $fixture.Replace('@VISUAL@', (Read-FocusMethod $visual 'void ComponentView::UpdateFocusVisual'))
$fixture = $fixture.Replace('@NUDGES@', (Read-FocusMethod $visual 'facebook::react::RectangleEdges<bool> ComponentView::focusNudges'))
$fixture = $fixture.Replace('@RAW_METRICS@', (Read-FocusMethod $visual 'facebook::react::LayoutMetrics ComponentView::focusLayoutMetricsNoNudge'))
$fixture = $fixture.Replace('@METRICS@', (Read-FocusMethod $visual 'facebook::react::LayoutMetrics ComponentView::focusLayoutMetrics'))
$root = 'Composition/RootComponentView.cpp'
$fixture = $fixture.Replace('@SET@', (Read-FocusMethod $root 'void RootComponentView::SetFocusedComponent'))
$fixture = $fixture.Replace('@VISIBLE@', (Read-FocusMethod $root 'void RootComponentView::SetFocusVisible'))
$fixture = $fixture.Replace('@TRY@', (Read-FocusMethod $root 'bool RootComponentView::TrySetFocusedComponent'))
$fixture = $fixture.Replace('@UIA@', (Read-FocusMethod 'Composition/UiaHelpers.cpp' 'HRESULT UiaSetFocusHelper'))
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
