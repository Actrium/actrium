#include "pch.h"
#include "Transport.h"

#include <JSI/JsiApiContext.h>
#include <QuickJSSandboxJSI.h>
#include <new>

namespace actrium {
REACT_MODULE(ActriumRendererModule, L"ActriumRenderer")
struct ActriumRendererModule {
  REACT_INIT(Initialize)
  void Initialize(rn::ReactContext const& reactContext) noexcept {
    context = reactContext;
    Transport::Get().SetContext(reactContext);
  }

  REACT_SYNC_METHOD(regionalLocale)
  std::string regionalLocale() noexcept {
    wchar_t name[LOCALE_NAME_MAX_LENGTH];
    if (!GetUserDefaultLocaleName(name, LOCALE_NAME_MAX_LENGTH))
      return {};
    try {
      return winrt::to_string(name);
    } catch (std::bad_alloc const&) {
      // Let the Host fall back to the RNW application locale.
      return {};
    }
  }

  REACT_SYNC_METHOD(installSandbox)
  bool installSandbox() noexcept {
    try {
      if (installed)
        return true;
      auto runtime = rn::TryGetOrCreateContextRuntime(context);
      if (runtime) {
        quickjs_sandbox::QuickJSSandboxModule::install(*runtime);
        installed = true;
      }
      return installed;
    } catch (...) {
      return false;
    }
  }

  REACT_METHOD(request)
  void request(std::string payload, rn::ReactPromise<std::string> promise) noexcept {
    try {
      Transport::Get().Request(payload, promise);
    } catch (std::exception const& error) {
      promise.Reject(error.what());
    } catch (winrt::hresult_error const& error) {
      promise.Reject(winrt::to_string(error.message()).c_str());
    }
  }

 private:
  rn::ReactContext context{nullptr};
  bool installed{};
};
}
