#include "pch.h"
#include "GuestSvgProvider.h"
#include "Transport.h"

#include <activation.h>
#include <algorithm>
#include <cstring>
#include <d3d11.h>
#include <memory>
#include <stdexcept>
#include <thread>
#include <vector>
#include <winrt/Microsoft.Graphics.DirectX.h>
#include <winrt/Microsoft.UI.Composition.Interop.h>
#include <winrt/Microsoft.UI.Input.h>
#include <winrt/Microsoft.UI.Interop.h>
#include <winrt/Windows.Graphics.h>
#include <winrt/Windows.Security.Cryptography.h>
#include <winrt/Windows.Storage.Streams.h>
#include <Microsoft.UI.Input.InputPreTranslateSource.Interop.h>

#pragma comment(lib, "d3d11.lib")

namespace actrium {
namespace composition = winrt::Microsoft::UI::Composition;
namespace content = winrt::Microsoft::UI::Content;
namespace dispatch = winrt::Microsoft::UI::Dispatching;
namespace input = winrt::Microsoft::UI::Input;
namespace inputAbi = ABI::Microsoft::UI::Input;

namespace {
constexpr wchar_t ViewClass[] = L"Actrium.Rnw.View";

void WriteValue(rn::IJSValueWriter const& writer, json::IJsonValue const& value) {
  switch (value.ValueType()) {
    case json::JsonValueType::Null: writer.WriteNull(); break;
    case json::JsonValueType::Boolean: writer.WriteBoolean(value.GetBoolean()); break;
    case json::JsonValueType::Number: writer.WriteDouble(value.GetNumber()); break;
    case json::JsonValueType::String: writer.WriteString(value.GetString()); break;
    case json::JsonValueType::Object:
      writer.WriteObjectBegin();
      for (auto const& item : value.GetObject()) {
        writer.WritePropertyName(item.Key());
        WriteValue(writer, item.Value());
      }
      writer.WriteObjectEnd();
      break;
    case json::JsonValueType::Array:
      writer.WriteArrayBegin();
      for (auto const& item : value.GetArray())
        WriteValue(writer, item);
      writer.WriteArrayEnd();
      break;
  }
}

// Read the island itself, including hidden tabs. HWND printing misses composition content.
winrt::com_ptr<ID3D11Device> SnapshotDevice() {
  static std::mutex gate;
  static winrt::com_ptr<ID3D11Device> device;
  std::lock_guard lock(gate);
  if (!device || FAILED(device->GetDeviceRemovedReason())) {
    device = nullptr;
    auto create = [](D3D_DRIVER_TYPE driver, ID3D11Device** output) {
      return D3D11CreateDevice(nullptr, driver, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
                               D3D11_SDK_VERSION, output, nullptr, nullptr);
    };
    if (FAILED(create(D3D_DRIVER_TYPE_HARDWARE, device.put())))
      winrt::check_hresult(create(D3D_DRIVER_TYPE_WARP, device.put()));
  }
  return device;
}

json::JsonObject ReadSnapshot(ID3D11Device* device, composition::ICompositionSurface const& surface,
                              UINT width, UINT height) {
  D3D11_TEXTURE2D_DESC desc{width, height, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0},
                            D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, 0};
  winrt::com_ptr<ID3D11Texture2D> texture;
  winrt::check_hresult(device->CreateTexture2D(&desc, nullptr, texture.put()));
  winrt::check_hresult(surface.as<composition::ICompositionDrawingSurfaceInterop2>()->CopySurface(
      texture.get(), 0, 0, nullptr));
  std::vector<uint8_t> pixels(width * height * 4);
  {
    // The D3D immediate context is shared by captures in this Helper.
    static std::mutex gate;
    std::lock_guard lock(gate);
    winrt::com_ptr<ID3D11DeviceContext> context;
    device->GetImmediateContext(context.put());
    D3D11_MAPPED_SUBRESOURCE map{};
    winrt::check_hresult(context->Map(texture.get(), 0, D3D11_MAP_READ, 0, &map));
    auto rowBytes = width * 4;
    for (UINT y = 0; y < height; ++y)
      std::memcpy(pixels.data() + y * rowBytes, static_cast<BYTE*>(map.pData) + y * map.RowPitch, rowBytes);
    context->Unmap(texture.get(), 0);
  }
  using Buffer = winrt::Windows::Security::Cryptography::CryptographicBuffer;
  json::JsonObject result;
  result.SetNamedValue(L"width", json::JsonValue::CreateNumberValue(width));
  result.SetNamedValue(L"height", json::JsonValue::CreateNumberValue(height));
  Put(result, L"bgra", Buffer::EncodeToBase64String(Buffer::CreateFromByteArray(pixels)));
  return result;
}

// Resolve browser accelerators before the focused RichEdit can consume them.
// Ordinary typing, IME, editing keys and Tab traversal stay inside the island.
struct FocusShortcuts : winrt::implements<FocusShortcuts, inputAbi::IInputPreTranslateKeyboardSourceHandler> {
  FocusShortcuts(HWND panel, json::JsonArray const& shortcuts) : parent(panel) {
    for (auto const& key : shortcuts)
      allowed.push_back(static_cast<int>(key.GetNumber()));
  }

  HRESULT __stdcall OnDirectMessage(inputAbi::IInputPreTranslateKeyboardSourceInterop*, MSG const* msg,
                                    UINT modifiers, bool* handled) noexcept override {
    if (*handled || msg->message != WM_KEYDOWN || (modifiers & FALT) ||
        GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0)
      return S_OK;
    // Match the Shift and Control bits of the WinForms Keys sent by the Host.
    const int keys = static_cast<int>(msg->wParam) | ((modifiers & FSHIFT) ? 1 << 16 : 0) |
        ((modifiers & FCONTROL) ? 1 << 17 : 0);
    if (std::find(allowed.begin(), allowed.end(), keys) == allowed.end())
      return S_OK;
    constexpr UINT shortcutMessage = WM_APP + 0x41;
    const auto root = GetAncestor(parent, GA_ROOT);
    if (root && root == GetForegroundWindow() && IsChild(parent, GetFocus()))
      *handled = PostMessageW(root, shortcutMessage, keys, reinterpret_cast<LPARAM>(parent)) != FALSE;
    return S_OK;
  }

  HRESULT __stdcall OnTreeMessage(inputAbi::IInputPreTranslateKeyboardSourceInterop*, MSG const*, UINT,
                                  bool*) noexcept override {
    return S_OK;
  }

 private:
  HWND parent;
  std::vector<int> allowed;
};

class View {
 public:
  ~View() {
    if (pointerSource && pointerPressed.value)
      pointerSource.PointerPressed(pointerPressed);
    if (island)
      island.ReactViewHost(nullptr);
    if (bridge)
      bridge.Close();
    if (window)
      DestroyWindow(window);
  }

  static void RegisterWindowClass() {
    WNDCLASSW type{};
    type.lpfnWndProc = WindowProc;
    type.hInstance = GetModuleHandleW(nullptr);
    type.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    type.lpszClassName = ViewClass;
    if (!::RegisterClassW(&type))
      winrt::throw_last_error();
  }

  void Attach(HWND parent, rn::IReactViewHost const& viewHost, composition::Compositor const& compositor,
              json::JsonArray const& shortcuts) {
    RECT client{};
    if (!GetClientRect(parent, &client))
      winrt::throw_last_error();
    window = CreateWindowExW(0, ViewClass, L"", WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                            0, 0, client.right, client.bottom, nullptr, nullptr, GetModuleHandleW(nullptr), this);
    if (!window)
      winrt::throw_last_error();
    island = rn::ReactNativeIsland(compositor);
    bridge = content::DesktopChildSiteBridge::Create(
        compositor, winrt::Microsoft::UI::GetWindowIdFromWindow(window));
    bridge.Connect(island.Island());
    keyboardSource = input::InputPreTranslateKeyboardSource::GetForIsland(island.Island());
    shortcutHandler = winrt::make_self<FocusShortcuts>(parent, shortcuts);
    winrt::check_hresult(keyboardSource.as<inputAbi::IInputPreTranslateKeyboardSourceInterop>()->SetPreTranslateHandler(shortcutHandler.get()));
    bridge.ResizePolicy(content::ContentSizePolicy::ResizeContentToParentWindow);
    // Transfer keyboard focus before RNW selects the clicked control.
    pointerSource = input::InputPointerSource::GetForIsland(island.Island());
    pointerPressed = pointerSource.PointerPressed(
        [this](auto const&, input::PointerEventArgs const& args) {
          if (args.CurrentPoint().Properties().PointerUpdateKind() == input::PointerUpdateKind::LeftButtonPressed)
            Focus();
        });
    island.ReactViewHost(viewHost);
    Layout();
    bridge.Show();
    SetWindowLongW(window, GWL_STYLE, (GetWindowLongW(window, GWL_STYLE) & ~WS_POPUP) | WS_CHILD | WS_TABSTOP);
    SetLastError(ERROR_SUCCESS);
    if (!SetParent(window, parent) && GetLastError() != ERROR_SUCCESS)
      winrt::throw_last_error();
    Resize(client.right, client.bottom);
  }

  void Resize(int width, int height) const {
    if (!SetWindowPos(window, nullptr, 0, 0, width, height, SWP_NOZORDER | SWP_NOACTIVATE))
      winrt::throw_last_error();
  }

  void Show(bool visible) const {
    ShowWindow(window, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
  }

  void Focus() const {
    if (!input::InputFocusController::GetForIsland(island.Island()).HasFocus())
      SetFocus(winrt::Microsoft::UI::GetWindowFromWindowId(bridge.WindowId()));
  }

  void RestoreFocus() const {
    // A newer click or tab switch can supersede a queued Host request.
    // NavigateFocus can itself take focus, so validate the handoff first.
    const auto parent = GetParent(window);
    const auto root = GetAncestor(window, GA_ROOT);
    if (!parent || !root || GetFocus() != parent || root != GetForegroundWindow() ||
        !IsWindowEnabled(root) || !IsWindowEnabled(parent) || !IsWindowVisible(window))
      return;
    (void)island.NavigateFocus(rn::FocusNavigationRequest(rn::FocusNavigationReason::Restore));
    if (GetFocus() == parent)
      Focus();
  }

  HWND Handle() const { return window; }
  composition::Visual RootVisual() const { return island.RootVisual(); }

 private:
  static LRESULT CALLBACK WindowProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam) {
    if (message == WM_NCCREATE) {
      auto create = reinterpret_cast<CREATESTRUCTW*>(lParam);
      SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    }
    if (message == WM_SIZE || message == WM_DPICHANGED_AFTERPARENT) {
      auto view = reinterpret_cast<View*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
      if (view)
        view->Layout();
    }
    if (message == WM_NCDESTROY) {
      if (auto view = reinterpret_cast<View*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA)))
        view->window = nullptr;
      SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
  }

  void Layout() const {
    if (!island)
      return;
    RECT client{};
    if (GetClientRect(window, &client)) {
      auto scale = GetDpiForWindow(window) / 96.0f;
      island.ScaleFactor(scale);
      rn::LayoutConstraints constraints;
      constraints.LayoutDirection = rn::LayoutDirection::Undefined;
      constraints.MinimumSize = constraints.MaximumSize =
          {static_cast<float>(client.right) / scale, static_cast<float>(client.bottom) / scale};
      island.Arrange(constraints, {0, 0});
    }
  }

  HWND window{};
  rn::ReactNativeIsland island{nullptr};
  content::DesktopChildSiteBridge bridge{nullptr};
  input::InputPointerSource pointerSource{nullptr};
  // Members are destroyed in reverse order. Keep the handler alive through source teardown.
  winrt::com_ptr<FocusShortcuts> shortcutHandler;
  input::InputPreTranslateKeyboardSource keyboardSource{nullptr};
  winrt::event_token pointerPressed{};
};

struct PackageProvider : winrt::implements<PackageProvider, rn::IReactPackageProvider> {
  void CreatePackage(rn::IReactPackageBuilder const& builder) noexcept {
    AddAttributedModules(builder, true);
    RegisterGuestSvgProvider(builder);
    RegisterDiagramImageProvider(builder);
  }
};

rn::IReactPackageProvider LoadNativePackage(const wchar_t *library, const winrt::hstring &runtimeClass) {
  const auto module = LoadLibraryExW(library, nullptr, LOAD_LIBRARY_SEARCH_APPLICATION_DIR);
  if (!module) winrt::throw_last_error();
  using GetActivationFactory = HRESULT(WINAPI *)(HSTRING, IActivationFactory **);
  const auto getFactory = reinterpret_cast<GetActivationFactory>(GetProcAddress(module, "DllGetActivationFactory"));
  if (!getFactory) winrt::throw_last_error();
  winrt::com_ptr<IActivationFactory> factory;
  winrt::check_hresult(getFactory(static_cast<HSTRING>(winrt::get_abi(runtimeClass)), factory.put()));
  winrt::com_ptr<IInspectable> provider;
  winrt::check_hresult(factory->ActivateInstance(provider.put()));
  return provider.as<rn::IReactPackageProvider>();
}

class Renderer {
 public:
  Renderer(composition::Compositor const& rootCompositor, HWND bootstrap)
      : compositor(rootCompositor) {
    View::RegisterWindowClass();
    auto settings = host.InstanceSettings();
    auto modulePath = std::wstring(32768, L'\0');
    auto length = GetModuleFileNameW(nullptr, modulePath.data(), static_cast<DWORD>(modulePath.size()));
    if (!length || length == modulePath.size())
      winrt::throw_last_error();
    modulePath.resize(length);
    auto bundle = L"file://" + modulePath.substr(0, modulePath.find_last_of(L"\\/")) + L"\\Bundle\\";
    settings.BundleRootPath(winrt::hstring(bundle));
    settings.JavaScriptBundleFile(L"actrium.windows");
    settings.UseFastRefresh(false);
    settings.UseDeveloperSupport(false);
    auto packages = settings.PackageProviders();
    packages.Append(winrt::make<PackageProvider>());
    packages.Append(LoadNativePackage(L"RNSVG.dll", L"RNSVG.ReactPackageProvider"));
    packages.Append(LoadNativePackage(L"SupramarkMarkdownNative.dll", L"SupramarkMarkdownNative.ReactPackageProvider"));
    packages.Append(LoadNativePackage(L"SupramarkD2Native.dll", L"SupramarkD2Native.ReactPackageProvider"));
    packages.Append(LoadNativePackage(L"SupramarkMermaidNative.dll", L"SupramarkMermaidNative.ReactPackageProvider"));
    packages.Append(LoadNativePackage(L"SupramarkPlantumlNative.dll", L"SupramarkPlantumlNative.ReactPackageProvider"));
    packages.Append(LoadNativePackage(L"GraphvizNative.dll", L"GraphvizNative.ReactPackageProvider"));
    settings.Properties().Set(rn::ReactDispatcherHelper::UIDispatcherProperty(), rn::ReactDispatcherHelper::UIThreadDispatcher());
    rn::ReactCoreInjection::SetTopLevelWindowId(settings.Properties(), reinterpret_cast<uint64_t>(bootstrap));
    rn::Composition::CompositionUIService::SetCompositor(settings, compositor);
    host.ReloadInstance();
  }

  void Handle(json::JsonObject const& packet) {
    auto type = packet.GetNamedString(L"type");
    auto id = packet.GetNamedString(L"view");
    auto result = json::JsonObject();
    if (type == L"open") {
      auto data = packet.GetNamedObject(L"data");
      if (views.contains(std::wstring(id)))
        throw std::runtime_error("The ACTR view already exists.");
      auto props = data.GetNamedObject(L"props");
      rn::ReactViewOptions options;
      options.ComponentName(L"RuntimeApp");
      options.InitialProps([props](rn::IJSValueWriter const& writer) {
        WriteValue(writer, props);
      });
      views.emplace(std::wstring(id), GuestView{rn::ReactCoreInjection::MakeViewHost(host, options), nullptr});
    } else if (type == L"attach") {
      auto data = packet.GetNamedObject(L"data");
      auto found = views.find(std::wstring(id));
      if (found == views.end() || found->second.surface)
        throw std::runtime_error("The ACTR view is missing or already attached.");
      auto parent = reinterpret_cast<HWND>(std::stoull(std::wstring(data.GetNamedString(L"parent"))));
      DWORD owner{};
      GetWindowThreadProcessId(parent, &owner);
      if (!owner || owner != static_cast<DWORD>(data.GetNamedNumber(L"owner")))
        throw std::runtime_error("The ACTR view parent does not belong to the Host.");
      auto surface = std::make_unique<View>();
      surface->Attach(parent, found->second.host, compositor, data.GetNamedArray(L"focusShortcuts", json::JsonArray{}));
      Put(result, L"hwnd", winrt::hstring(std::to_wstring(reinterpret_cast<uintptr_t>(surface->Handle()))));
      found->second.surface = std::move(surface);
    } else if (type == L"detach") {
      if (auto view = views.find(std::wstring(id)); view != views.end())
        view->second.surface.reset();
    } else if (type == L"close") {
      Transport::Get().CloseView(id);
      views.erase(std::wstring(id));
    } else if (auto view = views.find(std::wstring(id)); view != views.end() && view->second.surface) {
      if (type == L"snapshot") {
        CaptureSnapshot(packet, view->second.surface->RootVisual());
        return;
      }
      if (type == L"show")
        view->second.surface->Show(packet.GetNamedObject(L"data").GetNamedBoolean(L"visible"));
      else if (type == L"size") {
        auto data = packet.GetNamedObject(L"data");
        view->second.surface->Resize(static_cast<int>(data.GetNamedNumber(L"width")), static_cast<int>(data.GetNamedNumber(L"height")));
      } else if (type == L"focus")
        view->second.surface->RestoreFocus();
    }
    Reply(packet, result);
  }

  static winrt::fire_and_forget CaptureSnapshot(json::JsonObject packet, composition::Visual visual) {
    try {
      co_await winrt::resume_background();
      namespace dx = winrt::Microsoft::Graphics::DirectX;
      auto size = visual.Size();
      if (size.x < 1 || size.y < 1 || size.x > 16384 || size.y > 16384)
        throw std::runtime_error("Invalid RNW snapshot size.");
      auto device = SnapshotDevice();
      composition::ICompositionGraphicsDevice graphics{nullptr};
      auto compositor = visual.Compositor();
      winrt::check_hresult(compositor.as<composition::ICompositorInterop>()->CreateGraphicsDevice(
          device.get(), &graphics));
      // Scale a separate visual so the live island keeps its layout and only thumbnail pixels reach the CPU.
      auto source = compositor.CreateVisualSurface();
      source.SourceVisual(visual);
      source.SourceSize(size);
      auto brush = compositor.CreateSurfaceBrush(source);
      brush.Stretch(composition::CompositionStretch::Fill);
      auto preview = compositor.CreateSpriteVisual();
      constexpr int maxEdge = 512;
      auto scale = maxEdge / std::max({size.x, size.y, static_cast<float>(maxEdge)});
      auto width = std::clamp(static_cast<int>(size.x * scale), 1, maxEdge);
      auto height = std::clamp(static_cast<int>(size.y * scale), 1, maxEdge);
      preview.Size({static_cast<float>(width), static_cast<float>(height)});
      preview.Brush(brush);
      auto surface = co_await graphics.as<composition::CompositionGraphicsDevice>().CaptureAsync(
          preview, {width, height}, dx::DirectXPixelFormat::B8G8R8A8UIntNormalized,
          dx::DirectXAlphaMode::Premultiplied, 1.f);
      auto result = ReadSnapshot(device.get(), surface, width, height);
      try {
        Reply(packet, result);
      } catch (std::runtime_error const&) {
        // A failed pipe write may have sent part of the frame. Never retry it.
        Transport::Get().FailPending();
      }
    } catch (winrt::hresult_error const&) {
      ReplySnapshotFailure(packet);
    } catch (std::exception const&) {
      ReplySnapshotFailure(packet);
    }
  }

  static void ReplySnapshotFailure(json::JsonObject const& packet) noexcept {
    try {
      // Preserve the original capture or serialization error, including WinRT failures.
      Reply(packet, nullptr, winrt::to_message());
    } catch (...) {
      // Even the small error reply could not be delivered to the Host.
      Transport::Get().FailPending();
    }
  }

  void Shutdown() {
    views.clear();
    auto unload = host.UnloadInstance();
    unload.Completed([dispatcher = dispatch::DispatcherQueue::GetForCurrentThread()](auto, auto) {
      dispatcher.TryEnqueue([] { PostQuitMessage(0); });
    });
  }

  static void Reply(json::JsonObject const& packet, json::IJsonValue const& result, winrt::hstring const& error = L"") {
    auto request = packet.GetNamedString(L"id", L"");
    if (request.empty())
      return;
    json::JsonObject message;
    Put(message, L"type", L"reply");
    Put(message, L"id", request);
    if (error.empty())
      message.SetNamedValue(L"result", result);
    else
      Put(message, L"error", error);
    Transport::Get().Send(message);
  }

 private:
  struct GuestView {
    rn::IReactViewHost host;
    std::unique_ptr<View> surface;
  };
  rn::ReactNativeHost host;
  composition::Compositor compositor;
  std::unordered_map<std::wstring, GuestView> views;
};
}

int Run() {
  winrt::init_apartment(winrt::apartment_type::single_threaded);
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  auto controller = dispatch::DispatcherQueueController::CreateOnCurrentThread();
  auto dispatcher = controller.DispatcherQueue();
  composition::Compositor compositor;
  auto bootstrap = winrt::Microsoft::UI::Windowing::AppWindow::Create();
  Renderer renderer(compositor, winrt::Microsoft::UI::GetWindowFromWindowId(bootstrap.Id()));
  std::thread reader([&renderer, dispatcher] {
    try {
      while (auto packet = Transport::Get().Read()) {
        auto type = packet.GetNamedString(L"type");
        if (type == L"reply") {
          Transport::Get().Complete(packet);
          continue;
        }
        if (type == L"event") {
          Transport::Get().Emit(packet);
          continue;
        }
        if (!dispatcher.TryEnqueue([&renderer, packet] {
              try {
                renderer.Handle(packet);
              } catch (winrt::hresult_error const& error) {
                Renderer::Reply(packet, json::JsonValue::CreateNullValue(), error.message());
              } catch (std::exception const& error) {
                Renderer::Reply(packet, json::JsonValue::CreateNullValue(), winrt::to_hstring(error.what()));
              }
            }))
          break;
      }
    } catch (...) {
      // EOF and invalid frames both end the process's connection.
    }
    Transport::Get().FailPending();
    dispatcher.TryEnqueue([&renderer] { renderer.Shutdown(); });
  });
  dispatcher.RunEventLoop();
  CancelSynchronousIo(reader.native_handle());
  reader.join();
  bootstrap.Destroy();
  controller.ShutdownQueue();
  return 0;
}
}

int WINAPI WinMain(HINSTANCE, HINSTANCE, PSTR, int) {
  try {
    return actrium::Run();
  } catch (...) {
    return 1;
  }
}
