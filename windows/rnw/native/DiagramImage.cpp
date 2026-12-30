#include "pch.h"
#include "GuestSvgProvider.h"
#include <actrium_svg.h>
#include <d2d1_3.h>
#include <AutoDraw.h>
#include <string_view>
#include <winrt/Windows.Security.Cryptography.h>
#include <cmath>
#include <memory>
#include <vector>

namespace actrium {
namespace {
namespace rn = winrt::Microsoft::ReactNative;
namespace comp = rn::Composition;
namespace graphics = winrt::Windows::Graphics::DirectX;
using winrt::Windows::Foundation::Size;

struct Bitmap {
  winrt::handle ready{::CreateEventW(nullptr, TRUE, FALSE, nullptr)};
  UINT32 width{}, height{};
  std::vector<uint8_t> bgra;
};

void OnRaster(void *context, const uint8_t *rgba, size_t length) noexcept {
  std::unique_ptr<std::shared_ptr<Bitmap>> held(static_cast<std::shared_ptr<Bitmap> *>(context));
  auto &image = **held;
  if (rgba && length == image.bgra.size()) {
    for (size_t i = 0; i < length; i += 4) {
      image.bgra[i] = rgba[i + 2];
      image.bgra[i + 1] = rgba[i + 1];
      image.bgra[i + 2] = rgba[i];
      image.bgra[i + 3] = rgba[i + 3];
    }
  } else {
    image.bgra.clear();
  }
  ::SetEvent(image.ready.get());
}

comp::Experimental::IBrush Present(comp::Experimental::ICompositionContext const &context,
                                   Bitmap const &image) {
  Size size{static_cast<float>(image.width), static_cast<float>(image.height)};
  auto brush = context.CreateDrawingSurfaceBrush(
      size, graphics::DirectXPixelFormat::B8G8R8A8UIntNormalized, graphics::DirectXAlphaMode::Premultiplied);
  POINT offset{};
  ::Microsoft::ReactNative::Composition::AutoDrawDrawingSurface draw(brush, 1.0f, &offset);
  auto target = draw.GetRenderTarget();
  if (!target) return nullptr;
  const D2D1_BITMAP_PROPERTIES format = {
      {DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96.0f, 96.0f};
  winrt::com_ptr<ID2D1Bitmap> bitmap;
  auto renderTarget = static_cast<ID2D1RenderTarget *>(target);
  winrt::check_hresult(renderTarget->CreateBitmap({image.width, image.height}, image.bgra.data(),
      image.width * 4, &format, bitmap.put()));
  D2D1_RECT_F rect{static_cast<float>(offset.x), static_cast<float>(offset.y),
      offset.x + size.Width, offset.y + size.Height};
  renderTarget->Clear(D2D1::ColorF(D2D1::ColorF::Black, 0.0f));
  renderTarget->DrawBitmap(bitmap.get(), &rect);
  return brush;
}

uint64_t Start(std::wstring_view path, Size size, std::shared_ptr<Bitmap> const &image) {
  // The URI carries alignment, display scale in thousandths, then UTF-8 SVG (base64).
  if (!image->ready || path.size() < 6 || path.size() > 1400000 ||
      path[0] < L'0' || path[0] > L'2' || path[1] != L'/') return 0;
  auto separator = path.find(L'/', 2);
  if (separator == std::wstring_view::npos || separator > 7) return 0;
  unsigned scale = 0;
  for (auto c : path.substr(2, separator - 2)) {
    if (c < L'0' || c > L'9') return 0;
    scale = scale * 10 + (c - L'0');
  }
  float w = std::round(size.Width * scale / 1000.0f);
  float h = std::round(size.Height * scale / 1000.0f);
  if (!(w > 0 && h > 0 && w <= 8192 && h <= 8192 && w * h <= 4194304)) return 0;
  using winrt::Windows::Security::Cryptography::CryptographicBuffer;
  auto source = CryptographicBuffer::DecodeFromBase64String(winrt::hstring(path.substr(separator + 1)));
  winrt::com_array<uint8_t> bytes;
  CryptographicBuffer::CopyToByteArray(source, bytes);
  image->width = static_cast<UINT32>(w);
  image->height = static_cast<UINT32>(h);
  image->bgra.resize(image->width * image->height * 4);
  auto held = new std::shared_ptr<Bitmap>(image);
  auto ticket = actrium_svg_submit(bytes.data(), bytes.size(), image->width, image->height,
      static_cast<uint8_t>(path[0] - L'0'), held, OnRaster);
  if (!ticket) delete held;
  return ticket;
}

struct DiagramImage : winrt::implements<DiagramImage, comp::IUriImageProvider> {
  bool CanLoadImageUri(rn::IReactContext const &, winrt::Windows::Foundation::Uri const &uri) const {
    return uri.SchemeName() == L"actrium-diagram";
  }

  winrt::Windows::Foundation::IAsyncOperation<comp::ImageResponse> GetImageResponseAsync(
      rn::IReactContext const &, comp::ImageSource const &source) const {
    auto path = source.Uri().Path();
    auto size = source.Size();
    auto token = co_await winrt::get_cancellation_token();
    co_await winrt::resume_background();
    try {
      auto image = std::make_shared<Bitmap>();
      auto ticket = Start(path, size, image);
      if (!ticket) co_return comp::ImageFailedResponse(L"Invalid static diagram.");
      token.callback([ticket]() { actrium_svg_cancel(ticket); });
      co_await winrt::resume_on_signal(image->ready.get());
      if (image->bgra.empty()) co_return comp::ImageFailedResponse(L"Diagram rendering failed.");
      co_return comp::Experimental::UriBrushFactoryImageResponse(
          [image](rn::IReactContext const &, comp::Experimental::ICompositionContext const &context)
              -> comp::Experimental::IBrush {
            try {
              return Present(context, *image);
            } catch (winrt::hresult_error const &) {
              return nullptr;
            }
          });
    } catch (winrt::hresult_error const &) {
      co_return comp::ImageFailedResponse(L"Invalid diagram image.");
    }
  }
};
}

void RegisterDiagramImageProvider(rn::IReactPackageBuilder const &builder) {
  builder.as<rn::IReactPackageBuilderFabric>().AddUriImageProvider(winrt::make<DiagramImage>());
}
}
