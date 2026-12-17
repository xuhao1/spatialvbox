// d3d12-triangle: the smallest real Direct3D 12 program, as a smoke test for the DX12 -> Vulkan
// path of Stage 4 (VKD3D-Proton on Wine, x86_64 code translated by FEX-Emu, Mesa Turnip on the
// Adreno GPU, presented by the SpatialVBox compositor).
//
// It does what a game's renderer does at its core: creates a D3D12 device and a flip-model
// swap chain, compiles HLSL at run time (D3DCompile), builds a root signature and a pipeline
// state, and every frame records a command list, executes it, presents and waits on a fence.
// The triangle rotates, so a stuck frame is visible, and the frame rate is printed.
//
//   d3d12-triangle.exe [--frames N] [--width W] [--height H] [--vsync]
//
// Prints one line per second and a summary; exit code 0 only if every frame was presented.
// Built for x86_64 Windows with llvm-mingw by tools/stage4/dx12/build.sh (no Microsoft SDK).
#include <windows.h>

#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_4.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

namespace {

const UINT kBuffers = 3;

const char kShader[] = R"(
struct VsOut { float4 position : SV_POSITION; float4 color : COLOR; };
VsOut VSMain(float4 position : POSITION, float4 color : COLOR) {
    VsOut o; o.position = position; o.color = color; return o;
}
float4 PSMain(VsOut i) : SV_TARGET { return i.color; }
)";

struct Vertex {
    float position[3];
    float color[4];
};

#define CHECK(hr, what)                                                    \
    do {                                                                   \
        HRESULT check_hr = (hr);                                           \
        if (FAILED(check_hr)) {                                            \
            printf("d3d12-triangle: %s failed: 0x%08lx\n", what, (unsigned long)check_hr); \
            fflush(stdout);                                                \
            return 2;                                                      \
        }                                                                  \
    } while (0)

LRESULT CALLBACK WindowProc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
    if (message == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(window, message, wparam, lparam);
}

double Seconds() {
    LARGE_INTEGER now, frequency;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&frequency);
    return static_cast<double>(now.QuadPart) / static_cast<double>(frequency.QuadPart);
}

}  // namespace

int main(int argc, char** argv) {
    int frames_wanted = 600, width = 1280, height = 720;
    UINT sync_interval = 0;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--frames") && i + 1 < argc) frames_wanted = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--width") && i + 1 < argc) width = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--height") && i + 1 < argc) height = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--vsync")) sync_interval = 1;
    }
    setvbuf(stdout, nullptr, _IONBF, 0);

    WNDCLASSA window_class = {};
    window_class.lpfnWndProc = WindowProc;
    window_class.hInstance = GetModuleHandleA(nullptr);
    window_class.lpszClassName = "SvboxD3D12Triangle";
    window_class.hCursor = LoadCursorA(nullptr, MAKEINTRESOURCEA(32512));
    RegisterClassA(&window_class);
    RECT rect = {0, 0, width, height};
    AdjustWindowRect(&rect, WS_OVERLAPPEDWINDOW, FALSE);
    HWND window = CreateWindowExA(0, window_class.lpszClassName, "SpatialVBox D3D12 triangle (VKD3D-Proton)", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, rect.right - rect.left,
                                  rect.bottom - rect.top, nullptr, nullptr, window_class.hInstance, nullptr);
    if (!window) {
        printf("d3d12-triangle: CreateWindow failed (%lu)\n", GetLastError());
        return 2;
    }
    ShowWindow(window, SW_SHOW);

    IDXGIFactory4* factory = nullptr;
    CHECK(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "CreateDXGIFactory1");
    IDXGIAdapter1* adapter = nullptr;
    DXGI_ADAPTER_DESC1 adapter_desc = {};
    if (SUCCEEDED(factory->EnumAdapters1(0, &adapter))) adapter->GetDesc1(&adapter_desc);
    ID3D12Device* device = nullptr;
    CHECK(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)), "D3D12CreateDevice");
    D3D12_FEATURE_DATA_FEATURE_LEVELS levels = {};
    const D3D_FEATURE_LEVEL asked[] = {D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2};
    levels.NumFeatureLevels = 5;
    levels.pFeatureLevelsRequested = asked;
    device->CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &levels, sizeof(levels));
    printf("d3d12-triangle: adapter \"%ls\" vendor %04x device %04x, %u MB dedicated video memory, max feature level 0x%x\n", adapter_desc.Description, adapter_desc.VendorId,
           adapter_desc.DeviceId, static_cast<unsigned>(adapter_desc.DedicatedVideoMemory >> 20), static_cast<unsigned>(levels.MaxSupportedFeatureLevel));

    D3D12_COMMAND_QUEUE_DESC queue_desc = {};
    queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ID3D12CommandQueue* queue = nullptr;
    CHECK(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "CreateCommandQueue");

    DXGI_SWAP_CHAIN_DESC1 swap_desc = {};
    swap_desc.BufferCount = kBuffers;
    swap_desc.Width = static_cast<UINT>(width);
    swap_desc.Height = static_cast<UINT>(height);
    swap_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    swap_desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    swap_desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    swap_desc.SampleDesc.Count = 1;
    IDXGISwapChain1* swap1 = nullptr;
    CHECK(factory->CreateSwapChainForHwnd(queue, window, &swap_desc, nullptr, nullptr, &swap1), "CreateSwapChainForHwnd");
    IDXGISwapChain3* swap = nullptr;
    CHECK(swap1->QueryInterface(IID_PPV_ARGS(&swap)), "IDXGISwapChain3");

    D3D12_DESCRIPTOR_HEAP_DESC heap_desc = {};
    heap_desc.NumDescriptors = kBuffers;
    heap_desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
    ID3D12DescriptorHeap* rtv_heap = nullptr;
    CHECK(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&rtv_heap)), "CreateDescriptorHeap");
    const UINT rtv_size = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
    D3D12_CPU_DESCRIPTOR_HANDLE rtv_start = rtv_heap->GetCPUDescriptorHandleForHeapStart();
    ID3D12Resource* targets[kBuffers] = {};
    for (UINT i = 0; i < kBuffers; ++i) {
        CHECK(swap->GetBuffer(i, IID_PPV_ARGS(&targets[i])), "GetBuffer");
        D3D12_CPU_DESCRIPTOR_HANDLE handle = {rtv_start.ptr + static_cast<SIZE_T>(i) * rtv_size};
        device->CreateRenderTargetView(targets[i], nullptr, handle);
    }
    ID3D12CommandAllocator* allocator = nullptr;
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator)), "CreateCommandAllocator");

    // Root signature (no parameters) and pipeline state, shaders compiled from HLSL here.
    D3D12_ROOT_SIGNATURE_DESC root_desc = {};
    root_desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
    ID3DBlob *signature = nullptr, *errors = nullptr;
    CHECK(D3D12SerializeRootSignature(&root_desc, D3D_ROOT_SIGNATURE_VERSION_1, &signature, &errors), "D3D12SerializeRootSignature");
    ID3D12RootSignature* root = nullptr;
    CHECK(device->CreateRootSignature(0, signature->GetBufferPointer(), signature->GetBufferSize(), IID_PPV_ARGS(&root)), "CreateRootSignature");
    ID3DBlob *vs = nullptr, *ps = nullptr;
    HRESULT hr = D3DCompile(kShader, sizeof(kShader) - 1, "triangle.hlsl", nullptr, nullptr, "VSMain", "vs_5_0", 0, 0, &vs, &errors);
    if (FAILED(hr) && errors) printf("d3d12-triangle: vertex shader: %s\n", static_cast<const char*>(errors->GetBufferPointer()));
    CHECK(hr, "D3DCompile(vertex shader)");
    hr = D3DCompile(kShader, sizeof(kShader) - 1, "triangle.hlsl", nullptr, nullptr, "PSMain", "ps_5_0", 0, 0, &ps, &errors);
    if (FAILED(hr) && errors) printf("d3d12-triangle: pixel shader: %s\n", static_cast<const char*>(errors->GetBufferPointer()));
    CHECK(hr, "D3DCompile(pixel shader)");
    const D3D12_INPUT_ELEMENT_DESC layout[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 12, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pso_desc = {};
    pso_desc.InputLayout = {layout, 2};
    pso_desc.pRootSignature = root;
    pso_desc.VS = {vs->GetBufferPointer(), vs->GetBufferSize()};
    pso_desc.PS = {ps->GetBufferPointer(), ps->GetBufferSize()};
    pso_desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    pso_desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    pso_desc.RasterizerState.DepthClipEnable = TRUE;
    pso_desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    pso_desc.SampleMask = UINT_MAX;
    pso_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    pso_desc.NumRenderTargets = 1;
    pso_desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    pso_desc.SampleDesc.Count = 1;
    ID3D12PipelineState* pso = nullptr;
    CHECK(device->CreateGraphicsPipelineState(&pso_desc, IID_PPV_ARGS(&pso)), "CreateGraphicsPipelineState");
    ID3D12GraphicsCommandList* list = nullptr;
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, pso, IID_PPV_ARGS(&list)), "CreateCommandList");
    list->Close();

    // Vertex buffer in an upload heap, rewritten every frame (the triangle rotates).
    D3D12_HEAP_PROPERTIES upload = {};
    upload.Type = D3D12_HEAP_TYPE_UPLOAD;
    D3D12_RESOURCE_DESC buffer_desc = {};
    buffer_desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    buffer_desc.Width = sizeof(Vertex) * 3;
    buffer_desc.Height = 1;
    buffer_desc.DepthOrArraySize = 1;
    buffer_desc.MipLevels = 1;
    buffer_desc.SampleDesc.Count = 1;
    buffer_desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    ID3D12Resource* vertex_buffer = nullptr;
    CHECK(device->CreateCommittedResource(&upload, D3D12_HEAP_FLAG_NONE, &buffer_desc, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&vertex_buffer)), "CreateCommittedResource");
    Vertex* vertices = nullptr;
    D3D12_RANGE no_read = {0, 0};
    CHECK(vertex_buffer->Map(0, &no_read, reinterpret_cast<void**>(&vertices)), "Map");
    D3D12_VERTEX_BUFFER_VIEW vertex_view = {vertex_buffer->GetGPUVirtualAddress(), sizeof(Vertex) * 3, sizeof(Vertex)};

    ID3D12Fence* fence = nullptr;
    CHECK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
    HANDLE fence_event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    UINT64 fence_value = 0;
    printf("d3d12-triangle: device, %ux%u flip-model swap chain (%u buffers) and pipeline state created; rendering %d frames%s\n", width, height, kBuffers, frames_wanted,
           sync_interval ? " with vsync" : "");

    const double start = Seconds();
    double second_start = start;
    int presented = 0, in_second = 0;
    bool quit = false;
    while (!quit && presented < frames_wanted) {
        MSG message;
        while (PeekMessageA(&message, nullptr, 0, 0, PM_REMOVE)) {
            if (message.message == WM_QUIT) quit = true;
            TranslateMessage(&message);
            DispatchMessageA(&message);
        }
        const float angle = static_cast<float>((Seconds() - start) * 1.2);
        const float aspect = static_cast<float>(height) / static_cast<float>(width);
        const float colors[3][4] = {{1, 0.15f, 0.15f, 1}, {0.15f, 1, 0.15f, 1}, {0.2f, 0.35f, 1, 1}};
        for (int i = 0; i < 3; ++i) {
            const float a = angle + static_cast<float>(i) * 2.0943951f;
            vertices[i].position[0] = cosf(a) * 0.75f * aspect;
            vertices[i].position[1] = sinf(a) * 0.75f;
            vertices[i].position[2] = 0;
            memcpy(vertices[i].color, colors[i], sizeof(colors[i]));
        }
        const UINT index = swap->GetCurrentBackBufferIndex();
        allocator->Reset();
        list->Reset(allocator, pso);
        list->SetGraphicsRootSignature(root);
        D3D12_VIEWPORT viewport = {0, 0, static_cast<float>(width), static_cast<float>(height), 0, 1};
        D3D12_RECT scissor = {0, 0, width, height};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &scissor);
        D3D12_RESOURCE_BARRIER barrier = {};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition.pResource = targets[index];
        barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_PRESENT;
        barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_RENDER_TARGET;
        list->ResourceBarrier(1, &barrier);
        D3D12_CPU_DESCRIPTOR_HANDLE handle = {rtv_start.ptr + static_cast<SIZE_T>(index) * rtv_size};
        list->OMSetRenderTargets(1, &handle, FALSE, nullptr);
        const float clear[4] = {0.02f, 0.03f, 0.08f, 1.0f};
        list->ClearRenderTargetView(handle, clear, 0, nullptr);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->IASetVertexBuffers(0, 1, &vertex_view);
        list->DrawInstanced(3, 1, 0, 0);
        barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
        barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_PRESENT;
        list->ResourceBarrier(1, &barrier);
        list->Close();
        ID3D12CommandList* lists[] = {list};
        queue->ExecuteCommandLists(1, lists);
        hr = swap->Present(sync_interval, 0);
        if (FAILED(hr)) {
            printf("d3d12-triangle: Present failed at frame %d: 0x%08lx (device removed reason 0x%08lx)\n", presented, static_cast<unsigned long>(hr),
                   static_cast<unsigned long>(device->GetDeviceRemovedReason()));
            return 3;
        }
        queue->Signal(fence, ++fence_value);
        if (fence->GetCompletedValue() < fence_value) {
            fence->SetEventOnCompletion(fence_value, fence_event);
            WaitForSingleObject(fence_event, 5000);
        }
        ++presented;
        ++in_second;
        const double now = Seconds();
        if (now - second_start >= 1.0) {
            printf("d3d12-triangle: frame %d, %.1f fps\n", presented, in_second / (now - second_start));
            second_start = now;
            in_second = 0;
        }
    }
    const double elapsed = Seconds() - start;
    printf("d3d12-triangle: %d of %d frames presented in %.2f s, average %.1f fps\n", presented, frames_wanted, elapsed, elapsed > 0 ? presented / elapsed : 0.0);
    return presented == frames_wanted ? 0 : 1;
}
