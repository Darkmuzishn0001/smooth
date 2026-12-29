// Rive's own player behind a handful of C functions, for Smooth to load when a .riv file is to be
// shown. One `Stage` per graphics device, one `Actor` per artboard on screen. Everything here is
// called from the thread that made the stage.
#include "rive/animation/state_machine_input_instance.hpp"
#include "rive/animation/state_machine_instance.hpp"
#include "rive/artboard.hpp"
#include "rive/audio/audio_engine.hpp"
#include "rive/event.hpp"
#include "rive/event_report.hpp"
#include "rive/file.hpp"
#include "rive/renderer/cmd/deferred_host.hpp"
#include "rive/renderer/cmd/deferred_session.hpp"
#include "rive/renderer/d3d11/render_context_d3d_impl.hpp"
#include "rive/renderer/ore/ore_context.hpp"
#include "rive/renderer/rive_renderer.hpp"
#include "rive/scroll_event.hpp"
#include "rive/static_scene.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_asset_image_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_boolean_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_color_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_enum_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_number_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_string_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_instance_trigger_runtime.hpp"
#include "rive/viewmodel/runtime/viewmodel_runtime.hpp"
#include "ore/ore_d3d_shader_cache.hpp"
#include <d3dcommon.h>
#include <dxgi.h>
#include <memory>
#include <string>

using namespace rive;
using namespace rive::gpu;
using Microsoft::WRL::ComPtr;

#define API extern "C" __declspec(dllexport)

/// Changes whenever a function here does; Smooth refuses a player with another number.
constexpr uint32_t VERSION = 1;

/// Shader code kept from an earlier run, in the shape Direct3D hands it out.
class Kept final : public ID3DBlob
{
public:
  explicit Kept(std::vector<uint8_t> code) : m_code(std::move(code)) {}
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) override
  {
    if (id != __uuidof(IUnknown) && id != __uuidof(ID3DBlob))
      return *out = nullptr, E_NOINTERFACE;
    AddRef();
    *out = this;
    return S_OK;
  }
  ULONG STDMETHODCALLTYPE AddRef() override { return ++m_refs; }
  ULONG STDMETHODCALLTYPE Release() override
  {
    ULONG left = --m_refs;
    if (left == 0)
      delete this;
    return left;
  }
  void* STDMETHODCALLTYPE GetBufferPointer() override { return m_code.data(); }
  SIZE_T STDMETHODCALLTYPE GetBufferSize() override { return m_code.size(); }

private:
  std::vector<uint8_t> m_code;
  std::atomic<ULONG> m_refs{1};
};

/// Stands in front of the system's: Rive compiles the shaders it draws with at every start, a
/// quarter of a second in which nothing else happens. This keeps them where Rive keeps those of
/// scripts, and loads the compiler only when there is something new.
extern "C" HRESULT WINAPI D3DCompile(
    LPCVOID source, SIZE_T size, LPCSTR name, const D3D_SHADER_MACRO* defines, ID3DInclude* include,
    LPCSTR entry, LPCSTR target, UINT flags, UINT flags2, ID3DBlob** code, ID3DBlob** errors)
{
  static const ore::D3DShaderDiskStore store;
  const bool keep = defines == nullptr && include == nullptr;
  std::string key;
  std::vector<uint8_t> known;
  if (keep)
  {
    key = "smooth " + std::to_string(flags) + " " + std::to_string(flags2) + " " + target + " " + entry + "\n";
    key.append(static_cast<const char*>(source), size);
    // A container of shader code opens with its tag and holds its own size.
    uint32_t length = 0;
    if (store.load(key, &known) && known.size() >= 28 && memcmp(known.data(), "DXBC", 4) == 0 &&
        (memcpy(&length, known.data() + 24, 4), length == known.size()))
    {
      if (errors != nullptr)
        *errors = nullptr;
      *code = new Kept(std::move(known));
      return S_OK;
    }
  }
  static const auto compile = [] {
    HMODULE dll = LoadLibraryExW(L"d3dcompiler_47.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    return dll == nullptr ? nullptr : reinterpret_cast<decltype(&D3DCompile)>(GetProcAddress(dll, "D3DCompile"));
  }();
  if (compile == nullptr)
    return E_FAIL;
  HRESULT hr = compile(source, size, name, defines, include, entry, target, flags, flags2, code, errors);
  if (SUCCEEDED(hr) && keep)
  {
    auto* bytes = static_cast<const uint8_t*>((*code)->GetBufferPointer());
    store.save(key, std::vector<uint8_t>(bytes, bytes + (*code)->GetBufferSize()));
  }
  return hr;
}

struct Stage
{
  std::unique_ptr<RenderContext> context;
  // Pictures are drawn here and copied from here: the compositor's own textures cannot be written by shaders.
  rcp<RenderTargetD3D> target;
  ComPtr<ID3D11Texture2D> texture;
  uint32_t w = 0, h = 0;

  RenderContextD3DImpl* impl() const { return context->static_impl_cast<RenderContextD3DImpl>(); }
  bool fit(uint32_t width, uint32_t height)
  {
    if (target != nullptr && w == width && h == height)
      return true;
    target = nullptr;
    D3D11_TEXTURE2D_DESC d{};
    d.Width = width;
    d.Height = height;
    d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
    d.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    // Without unordered access Rive draws through a copy of its own, which it cannot make for this format.
    d.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS;
    if (FAILED(impl()->gpu()->CreateTexture2D(&d, nullptr, texture.ReleaseAndGetAddressOf())))
      return false;
    target = impl()->makeRenderTarget(width, height);
    target->setTargetTexture(texture);
    w = width;
    h = height;
    return true;
  }
};

/// Plays back what an artboard and its scripts recorded, onto the stage's texture.
class Sink : public cmd::HostFrameSink
{
public:
  explicit Sink(Stage& stage, bool ore) : HostFrameSink(true, 0, 0, ore), m_stage(stage)
  {
    // Direct3D 11 draws without a command buffer.
    m_useExternalCommandBuffer = false;
  }
  RenderContext* renderContext() override { return m_stage.context.get(); }
  RenderTarget* targetRenderTarget() override { return m_stage.target.get(); }
  Renderer* beginScreen(uint64_t, bool clear, uint32_t color) override
  {
    RenderContext::FrameDescriptor d{};
    d.renderTargetWidth = m_stage.w;
    d.renderTargetHeight = m_stage.h;
    d.loadAction = clear ? LoadAction::clear : LoadAction::preserveRenderTarget;
    d.clearColor = color;
    m_stage.context->beginFrame(d);
    m_renderer = std::make_unique<RiveRenderer>(m_stage.context.get());
    return m_renderer.get();
  }

private:
  Stage& m_stage;
  std::unique_ptr<RiveRenderer> m_renderer;
};

struct Actor
{
  Stage* stage;
  // Members go in reverse: what a file made through the session must go before it.
  std::unique_ptr<cmd::DeferredSession> session;
  cmd::DeferredInlineHost host;
  rcp<File> file;
  std::unique_ptr<ArtboardInstance> artboard;
  std::unique_ptr<Scene> scene;
  StateMachineInstance* machine = nullptr;
  rcp<ViewModelInstanceRuntime> values;
  Mat2D view, back;
  uint32_t w = 0, h = 0;
  bool stretch = false;

  /// Where the artboard sits in a picture of this size: whole and centred, or, if it is to stretch,
  /// laid out anew to fill it.
  void fit(uint32_t width, uint32_t height, float scale)
  {
    if (w == width && h == height)
      return;
    w = width;
    h = height;
    if (stretch)
    {
      artboard->width(w / scale);
      artboard->height(h / scale);
      artboard->advance(0.0f);
    }
    view = computeAlignment(
        Fit::contain,
        Alignment::center,
        AABB(0, 0, float(w), float(h)),
        artboard->bounds());
    back = view.invertOrIdentity();
  }
};

API uint32_t smooth_rive_version() { return VERSION; }

API Stage* smooth_rive_open(ID3D11Device* device)
{
  ComPtr<ID3D11DeviceContext> gpu;
  device->GetImmediateContext(gpu.GetAddressOf());
  D3DContextOptions options;
  ComPtr<IDXGIDevice> dxgi;
  ComPtr<IDXGIAdapter> adapter;
  DXGI_ADAPTER_DESC desc{};
  if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(dxgi.GetAddressOf()))) &&
      SUCCEEDED(dxgi->GetAdapter(adapter.GetAddressOf())) && SUCCEEDED(adapter->GetDesc(&desc)))
    options.isIntel = desc.VendorId == 0x163C || desc.VendorId == 0x8086 || desc.VendorId == 0x8087;
  auto context = RenderContextD3DImpl::MakeContext(ComPtr<ID3D11Device>(device), gpu, options);
  if (context == nullptr)
    return nullptr;
  auto stage = new Stage;
  stage->context = std::move(context);
  return stage;
}

/// Also lets go of the sound device, which Rive would keep from the first sound on.
API void smooth_rive_close(Stage* stage)
{
  AudioEngine::ReleaseRuntimeEngine();
  delete stage;
}

/// `artboard` and `machine` may be null for the ones the file starts with. `stretch`: its layout
/// follows the size it is drawn at.
API Actor* smooth_rive_play(
    Stage* stage, const uint8_t* bytes, size_t len, const char* artboard, const char* machine, bool stretch)
{
  auto a = std::make_unique<Actor>();
  a->stretch = stretch;
  a->stage = stage;
  auto* ore = stage->context->getOreContext();
  a->session = std::make_unique<cmd::DeferredSession>(
      ore != nullptr ? ore::ReplayCaps::from(*ore) : ore::ReplayCaps{});
  // Before the import: scripts may ask for the device as they start.
  a->session->bindRenderContext(stage->context.get());
  a->host.bindSession(a->session.get());
  ImportResult result;
  // Only scripts and shaders Rive has signed may run.
  a->file = File::import(Span<const uint8_t>(bytes, len), a->session.get(), &result, nullptr, nullptr, true);
  if (a->file == nullptr)
    return nullptr;
  a->artboard = artboard != nullptr ? a->file->artboardNamed(artboard) : a->file->artboardDefault();
  if (a->artboard == nullptr)
    return nullptr;
  auto model = a->file->createDefaultViewModelInstance(a->artboard.get());
  if (model != nullptr)
    a->artboard->bindViewModelInstance(model);
  auto played = machine != nullptr ? a->artboard->stateMachineNamed(machine) : a->artboard->defaultStateMachine();
  if (played == nullptr && machine == nullptr && a->artboard->stateMachineCount() > 0)
    played = a->artboard->stateMachineAt(0);
  if (played == nullptr && machine != nullptr)
    return nullptr;
  a->machine = played.get();
  if (played != nullptr)
    a->scene = std::move(played);
  else if (a->artboard->animationCount() > 0)
    a->scene = a->artboard->animationAt(0);
  else
    a->scene = std::make_unique<StaticScene>(a->artboard.get());
  if (model != nullptr)
  {
    a->scene->bindViewModelInstance(model);
    a->values = make_rcp<ViewModelInstanceRuntime>(model);
  }
  return a.release();
}

API void smooth_rive_drop(Actor* a) { delete a; }

API void smooth_rive_size(const Actor* a, float* w, float* h)
{
  *w = a->artboard->width();
  *h = a->artboard->height();
}

/// Move on by this many seconds. False once nothing moves any more: the last picture stays right
/// until a value is set or the pointer comes by.
API bool smooth_rive_advance(Actor* a, float seconds)
{
#ifdef WITH_RIVE_SCRIPTING_WASM
  a->file->frameBoundary();
#endif
  return a->scene->advanceAndApply(seconds);
}

/// Draw into `to` at `x`,`y`, `w`×`h` pixels, premultiplied BGRA. `scale` is pixels per unit, for
/// artboards that lay themselves out.
API bool smooth_rive_draw(Actor* a, ID3D11Texture2D* to, uint32_t x, uint32_t y, uint32_t w, uint32_t h, float scale)
{
  Stage& s = *a->stage;
  if (w == 0 || h == 0 || !s.fit(w, h))
    return false;
  a->fit(w, h, scale);
  a->host.beginRecord(true, 0, ore::Context::TargetDesc::color8(w, h, true));
  Renderer* r = a->host.screenRenderer();
  r->save();
  r->transform(a->view);
  a->artboard->draw(r);
  r->restore();
  bool drawn = false;
  Sink sink(s, a->host.replayOre());
  a->host.replayInline(sink, [&] {
    s.context->flush({.renderTarget = s.target.get()});
    drawn = true;
  });
  auto* gpu = s.impl()->gpuContext();
  if (!drawn)
  {
    // An artboard with nothing to show right now.
    float none[4] = {};
    gpu->ClearRenderTargetView(s.target->targetRTV(), none);
  }
  gpu->CopySubresourceRegion(to, 0, x, y, 0, s.texture.Get(), 0, nullptr);
  gpu->ClearState();
  return true;
}

/// 0 move, 1 down, 2 up, 3 leave. In pixels of the last picture. True when something took it.
API bool smooth_rive_pointer(Actor* a, uint32_t what, float x, float y)
{
  Vec2D at = a->back * Vec2D(x, y);
  HitResult hit = what == 0 ? a->scene->pointerMove(at)
                : what == 1 ? a->scene->pointerDown(at)
                : what == 2 ? a->scene->pointerUp(at)
                            : a->scene->pointerExit(at);
  return hit != HitResult::none;
}

/// The wheel, in pixels the content is to move.
API bool smooth_rive_scroll(Actor* a, float x, float y, float dx, float dy)
{
  ScrollEvent e;
  Vec2D o = a->back * Vec2D(0, 0);
  e.delta = a->back * Vec2D(dx, dy) - o;
  return a->scene->pointerScroll(a->back * Vec2D(x, y), e) != HitResult::none;
}

// Values go to the property of that name in the artboard's view model ("weather/rain" reaches into
// a nested one), or, in files made before those, to the input of the state machine. False: no such.

API bool smooth_rive_number(Actor* a, const char* name, float v)
{
  if (auto* p = a->values != nullptr ? a->values->propertyNumber(name) : nullptr)
    return p->value(v), true;
  if (auto* i = a->scene->getNumber(name))
    return i->value(v), true;
  return false;
}

API bool smooth_rive_bool(Actor* a, const char* name, bool v)
{
  if (auto* p = a->values != nullptr ? a->values->propertyBoolean(name) : nullptr)
    return p->value(v), true;
  if (auto* i = a->scene->getBool(name))
    return i->value(v), true;
  return false;
}

API bool smooth_rive_fire(Actor* a, const char* name)
{
  if (auto* p = a->values != nullptr ? a->values->propertyTrigger(name) : nullptr)
    return p->trigger(), true;
  if (auto* i = a->scene->getTrigger(name))
    return i->fire(), true;
  return false;
}

/// `v` is ARGB.
API bool smooth_rive_color(Actor* a, const char* name, uint32_t v)
{
  auto* p = a->values != nullptr ? a->values->propertyColor(name) : nullptr;
  return p != nullptr && (p->value(int(v)), true);
}

/// Text, or the name of one of a list's choices.
API bool smooth_rive_text(Actor* a, const char* name, const char* v)
{
  if (a->values == nullptr)
    return false;
  if (auto* p = a->values->propertyString(name))
    return p->value(v), true;
  if (auto* p = a->values->propertyEnum(name))
    return p->value(v), true;
  return false;
}

/// A PNG, JPEG or WebP file.
API bool smooth_rive_image(Actor* a, const char* name, const uint8_t* bytes, size_t len)
{
  auto* p = a->values != nullptr ? a->values->propertyImage(name) : nullptr;
  if (p == nullptr)
    return false;
  auto image = a->session->decodeImage(Span<const uint8_t>(bytes, len));
  return image != nullptr && (p->value(image.get()), true);
}

using Tell = void (*)(void* to, uint32_t kind, const char* name);

/// The names of the events the last step fired.
API void smooth_rive_events(const Actor* a, Tell tell, void* to)
{
  if (a->machine != nullptr)
    for (size_t i = 0; i < a->machine->reportedEventCount(); i++)
      tell(to, 0, a->machine->reportedEventAt(i).event()->name().c_str());
}

/// What a file has to offer: 1 artboard, 2 state machine of that artboard, then the properties of
/// this one, kind 16 and up being Rive's own type numbers.
API void smooth_rive_describe(const Actor* a, Tell tell, void* to)
{
  for (size_t i = 0; i < a->file->artboardCount(); i++)
  {
    tell(to, 1, a->file->artboardNameAt(i).c_str());
    if (auto* b = a->file->artboard(i))
      for (size_t m = 0; m < b->stateMachineCount(); m++)
        tell(to, 2, b->stateMachineNameAt(m).c_str());
  }
  if (a->values != nullptr)
    for (auto& p : a->values->properties())
      tell(to, 16 + uint32_t(p.type), p.name.c_str());
  for (size_t i = 0; i < a->scene->inputCount(); i++)
    tell(to, 3, a->scene->input(i)->name().c_str());
}
