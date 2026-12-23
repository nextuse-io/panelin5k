// SPDX-License-Identifier: MS-PL
/*++

Panelin5K indirect display driver.

Derived from Microsoft's IddSampleDriver (Windows-driver-samples, video/IndirectDisplay), licensed under the
Microsoft Public License (MS-PL); see NOTICE-MS-PL.txt. Copyright (c) Microsoft Corporation for the original parts.

What differs from the sample:
  * One monitor per device. The sender app creates the device (SwDeviceCreate) when a session starts and removes
    it when the session ends, so the monitor exists only while streaming.
  * The monitor is described by the receiver's panel: the app passes a P5kIddParams blob as a device property
    (preferred mode, pixels per inch, extra modes). The EDID is generated from it, with the real physical size
    so that Windows recommends the right scaling, and a unique serial number per device.
  * Frames are not processed: capture happens through Desktop Duplication in the app, the swap chain is only
    drained.

Environment: User Mode, UMDF 2

--*/

#include "Driver.h"
#include "Edid.h"

#include <initguid.h>
#include <devpropdef.h>
#include <mutex>
#include <algorithm>
#include <cstdio>
#include <cstdarg>

using namespace std;
using namespace Microsoft::WRL;
using namespace Panelin5K;

#pragma region log

// Development log: every setup step and its status, appended to C:\ProgramData\Panelin5K\idd.log (the folder is
// created by collect-crash.ps1 with write access for the driver host's account) and sent to OutputDebugString.
static void P5kLog(const char* Fmt, ...)
{
    char Line[512];
    SYSTEMTIME T;
    GetLocalTime(&T);
    int N = snprintf(Line, sizeof(Line), "%02u:%02u:%02u.%03u pid %lu: ", T.wHour, T.wMinute, T.wSecond, T.wMilliseconds,
        GetCurrentProcessId());
    va_list Args;
    va_start(Args, Fmt);
    if (N > 0 && N < (int) sizeof(Line)) vsnprintf(Line + N, sizeof(Line) - N, Fmt, Args);
    va_end(Args);
    Line[sizeof(Line) - 3] = 0;
    strcat_s(Line, "\r\n");
    OutputDebugStringA(Line);
    HANDLE F = CreateFileW(L"C:\\ProgramData\\Panelin5K\\idd.log", FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
        OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (F != INVALID_HANDLE_VALUE)
    {
        DWORD W = 0;
        WriteFile(F, Line, (DWORD) strlen(Line), &W, nullptr);
        CloseHandle(F);
    }
}

#pragma endregion

#pragma region records

static const DEVPROPKEY s_ParamsKey = { P5K_IDD_PARAMS_GUID_INIT, P5K_IDD_PARAMS_PID };

static mutex s_RecordsLock;
static vector<shared_ptr<DeviceRecord>> s_Records;

static bool ValidMode(const P5kIddMode& M)
{
    return M.width >= 640 && M.width <= 16384 && M.height >= 480 && M.height <= 16384 && M.hz >= 24 && M.hz <= 240;
}

static void AddUnique(vector<P5kIddMode>& List, const P5kIddMode& M)
{
    if (!ValidMode(M)) return;
    for (const auto& E : List) if (E.width == M.width && E.height == M.height && E.hz == M.hz) return;
    List.push_back(M);
}

// Defaults when the app passed nothing usable: the iMac 5K panel.
static void FillDefaults(P5kIddParams& P)
{
    P = {};
    P.version = P5K_IDD_PARAMS_VERSION;
    P.width = 5120; P.height = 2880; P.hz = 60; P.ppi = 218;
}

static shared_ptr<DeviceRecord> CreateRecord(WDFDEVICE Device)
{
    auto Rec = make_shared<DeviceRecord>();
    FillDefaults(Rec->Params);

    WDF_DEVICE_PROPERTY_DATA Data;
    WDF_DEVICE_PROPERTY_DATA_INIT(&Data, &s_ParamsKey);
    P5kIddParams Passed = {};
    ULONG Required = 0;
    DEVPROPTYPE Type = 0;
    NTSTATUS Status = WdfDeviceQueryPropertyEx(Device, &Data, sizeof(Passed), &Passed, &Required, &Type);
    P5kLog("params property: status 0x%08lx, size %lu (want %zu), version %u, %ux%u@%u, %u ppi", Status, Required,
        sizeof(Passed), Passed.version, Passed.width, Passed.height, Passed.hz, Passed.ppi);
    if (NT_SUCCESS(Status) && Required == sizeof(Passed) && Passed.version == P5K_IDD_PARAMS_VERSION &&
        ValidMode({ Passed.width, Passed.height, Passed.hz }))
    {
        Rec->Params = Passed;
    }
    P5kIddParams& P = Rec->Params;
    if (P.ppi < 20 || P.ppi > 1000) P.ppi = 96;
    if (P.mode_count > P5K_IDD_MAX_MODES) P.mode_count = P5K_IDD_MAX_MODES;

    // Modes: preferred first, then what the app listed; if that is all there is, add the usual smaller sizes.
    AddUnique(Rec->Modes, { P.width, P.height, P.hz });
    for (UINT32 i = 0; i < P.mode_count; i++) AddUnique(Rec->Modes, P.modes[i]);
    if (Rec->Modes.size() == 1)
    {
        AddUnique(Rec->Modes, { P.width / 2 & ~1u, P.height / 2 & ~1u, P.hz });
        AddUnique(Rec->Modes, { 1920, 1080, P.hz });
    }

    // A serial number that is unique per device instance: first bytes of a fresh GUID.
    GUID G = {};
    CoCreateGuid(&G);
    p5k::BuildEdid({ P.width, P.height, P.ppi, G.Data1 }, Rec->Edid);

    lock_guard<mutex> Lock(s_RecordsLock);
    s_Records.push_back(Rec);
    return Rec;
}

static void DropRecord(const shared_ptr<DeviceRecord>& Rec)
{
    lock_guard<mutex> Lock(s_RecordsLock);
    s_Records.erase(remove(s_Records.begin(), s_Records.end(), Rec), s_Records.end());
}

static shared_ptr<DeviceRecord> FindRecordByEdid(const void* Data, size_t Size)
{
    if (Size != sizeof(DeviceRecord::Edid)) return nullptr;
    lock_guard<mutex> Lock(s_RecordsLock);
    for (const auto& R : s_Records)
        if (memcmp(R->Edid, Data, Size) == 0) return R;
    return nullptr;
}

#pragma endregion

#pragma region helpers

static inline void FillSignalInfo(DISPLAYCONFIG_VIDEO_SIGNAL_INFO& Mode, DWORD Width, DWORD Height, DWORD VSync, bool bMonitorMode)
{
    Mode.totalSize.cx = Mode.activeSize.cx = Width;
    Mode.totalSize.cy = Mode.activeSize.cy = Height;

    // See https://docs.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-displayconfig_video_signal_info
    Mode.AdditionalSignalInfo.vSyncFreqDivider = bMonitorMode ? 0 : 1;
    Mode.AdditionalSignalInfo.videoStandard = 255;

    Mode.vSyncFreq.Numerator = VSync;
    Mode.vSyncFreq.Denominator = 1;
    Mode.hSyncFreq.Numerator = VSync * Height;
    Mode.hSyncFreq.Denominator = 1;

    Mode.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;

    Mode.pixelRate = ((UINT64) VSync) * ((UINT64) Width) * ((UINT64) Height);
}

static IDDCX_MONITOR_MODE CreateIddCxMonitorMode(DWORD Width, DWORD Height, DWORD VSync, IDDCX_MONITOR_MODE_ORIGIN Origin = IDDCX_MONITOR_MODE_ORIGIN_DRIVER)
{
    IDDCX_MONITOR_MODE Mode = {};

    Mode.Size = sizeof(Mode);
    Mode.Origin = Origin;
    FillSignalInfo(Mode.MonitorVideoSignalInfo, Width, Height, VSync, true);

    return Mode;
}

static IDDCX_TARGET_MODE CreateIddCxTargetMode(DWORD Width, DWORD Height, DWORD VSync)
{
    IDDCX_TARGET_MODE Mode = {};

    Mode.Size = sizeof(Mode);
    FillSignalInfo(Mode.TargetVideoSignalInfo.targetVideoSignalInfo, Width, Height, VSync, false);

    return Mode;
}

#pragma endregion

extern "C" DRIVER_INITIALIZE DriverEntry;

EVT_WDF_DRIVER_DEVICE_ADD P5kDeviceAdd;
EVT_WDF_DEVICE_D0_ENTRY P5kDeviceD0Entry;

EVT_IDD_CX_ADAPTER_INIT_FINISHED P5kAdapterInitFinished;
EVT_IDD_CX_ADAPTER_COMMIT_MODES P5kAdapterCommitModes;

EVT_IDD_CX_PARSE_MONITOR_DESCRIPTION P5kParseMonitorDescription;
EVT_IDD_CX_MONITOR_GET_DEFAULT_DESCRIPTION_MODES P5kMonitorGetDefaultModes;
EVT_IDD_CX_MONITOR_QUERY_TARGET_MODES P5kMonitorQueryModes;

EVT_IDD_CX_MONITOR_ASSIGN_SWAPCHAIN P5kMonitorAssignSwapChain;
EVT_IDD_CX_MONITOR_UNASSIGN_SWAPCHAIN P5kMonitorUnassignSwapChain;

struct IndirectDeviceContextWrapper
{
    IndirectDeviceContext* pContext;

    void Cleanup()
    {
        delete pContext;
        pContext = nullptr;
    }
};

struct IndirectMonitorContextWrapper
{
    IndirectMonitorContext* pContext;

    void Cleanup()
    {
        delete pContext;
        pContext = nullptr;
    }
};

// This macro creates the methods for accessing an IndirectDeviceContextWrapper as a context for a WDF object
WDF_DECLARE_CONTEXT_TYPE(IndirectDeviceContextWrapper);

WDF_DECLARE_CONTEXT_TYPE(IndirectMonitorContextWrapper);

extern "C" BOOL WINAPI DllMain(
    _In_ HINSTANCE hInstance,
    _In_ UINT dwReason,
    _In_opt_ LPVOID lpReserved)
{
    UNREFERENCED_PARAMETER(hInstance);
    UNREFERENCED_PARAMETER(lpReserved);
    if (dwReason == DLL_PROCESS_ATTACH) P5kLog("DllMain: loaded");

    return TRUE;
}

_Use_decl_annotations_
extern "C" NTSTATUS DriverEntry(
    PDRIVER_OBJECT  pDriverObject,
    PUNICODE_STRING pRegistryPath
)
{
    WDF_DRIVER_CONFIG Config;
    NTSTATUS Status;

    WDF_OBJECT_ATTRIBUTES Attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&Attributes);

    WDF_DRIVER_CONFIG_INIT(&Config, P5kDeviceAdd);

    Status = WdfDriverCreate(pDriverObject, pRegistryPath, &Attributes, &Config, WDF_NO_HANDLE);
    P5kLog("DriverEntry: WdfDriverCreate 0x%08lx", Status);
    return Status;
}

_Use_decl_annotations_
NTSTATUS P5kDeviceAdd(WDFDRIVER Driver, PWDFDEVICE_INIT pDeviceInit)
{
    NTSTATUS Status = STATUS_SUCCESS;
    WDF_PNPPOWER_EVENT_CALLBACKS PnpPowerCallbacks;

    UNREFERENCED_PARAMETER(Driver);

    // Register for power callbacks - only power-on is needed
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&PnpPowerCallbacks);
    PnpPowerCallbacks.EvtDeviceD0Entry = P5kDeviceD0Entry;
    WdfDeviceInitSetPnpPowerEventCallbacks(pDeviceInit, &PnpPowerCallbacks);

    IDD_CX_CLIENT_CONFIG IddConfig;
    IDD_CX_CLIENT_CONFIG_INIT(&IddConfig);

    // Mode changes from the app (resolution picker) will arrive as IOCTLs here (EvtIddCxDeviceIoControl); not used yet.
    IddConfig.EvtIddCxAdapterInitFinished = P5kAdapterInitFinished;

    IddConfig.EvtIddCxParseMonitorDescription = P5kParseMonitorDescription;
    IddConfig.EvtIddCxMonitorGetDefaultDescriptionModes = P5kMonitorGetDefaultModes;
    IddConfig.EvtIddCxMonitorQueryTargetModes = P5kMonitorQueryModes;
    IddConfig.EvtIddCxAdapterCommitModes = P5kAdapterCommitModes;
    IddConfig.EvtIddCxMonitorAssignSwapChain = P5kMonitorAssignSwapChain;
    IddConfig.EvtIddCxMonitorUnassignSwapChain = P5kMonitorUnassignSwapChain;

    Status = IddCxDeviceInitConfig(pDeviceInit, &IddConfig);
    P5kLog("DeviceAdd: IddCxDeviceInitConfig 0x%08lx (config size %lu)", Status, IddConfig.Size);
    if (!NT_SUCCESS(Status))
    {
        return Status;
    }

    WDF_OBJECT_ATTRIBUTES Attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&Attr, IndirectDeviceContextWrapper);
    Attr.EvtCleanupCallback = [](WDFOBJECT Object)
    {
        // Automatically cleanup the context when the WDF object is about to be deleted
        auto* pContext = WdfObjectGet_IndirectDeviceContextWrapper(Object);
        if (pContext)
        {
            pContext->Cleanup();
        }
    };

    WDFDEVICE Device = nullptr;
    Status = WdfDeviceCreate(&pDeviceInit, &Attr, &Device);
    P5kLog("DeviceAdd: WdfDeviceCreate 0x%08lx", Status);
    if (!NT_SUCCESS(Status))
    {
        return Status;
    }

    Status = IddCxDeviceInitialize(Device);
    P5kLog("DeviceAdd: IddCxDeviceInitialize 0x%08lx", Status);

    // Create a new device context object and attach it to the WDF device object
    auto* pContext = WdfObjectGet_IndirectDeviceContextWrapper(Device);
    pContext->pContext = new IndirectDeviceContext(Device);

    return Status;
}

_Use_decl_annotations_
NTSTATUS P5kDeviceD0Entry(WDFDEVICE Device, WDF_POWER_DEVICE_STATE PreviousState)
{
    // This function is called by WDF to start the device in the fully-on power state.
    P5kLog("D0Entry (previous state %d)", (int) PreviousState);
    auto* pContext = WdfObjectGet_IndirectDeviceContextWrapper(Device);
    pContext->pContext->InitAdapter();

    return STATUS_SUCCESS;
}

#pragma region Direct3DDevice

Direct3DDevice::Direct3DDevice(LUID AdapterLuid) : AdapterLuid(AdapterLuid)
{

}

Direct3DDevice::Direct3DDevice()
{
    AdapterLuid = LUID{};
}

HRESULT Direct3DDevice::Init()
{
    // The DXGI factory could be cached, but if a new render adapter appears on the system, a new factory needs to be
    // created. If caching is desired, check DxgiFactory->IsCurrent() each time and recreate the factory if !IsCurrent.
    HRESULT hr = CreateDXGIFactory2(0, IID_PPV_ARGS(&DxgiFactory));
    if (FAILED(hr))
    {
        return hr;
    }

    // Find the specified render adapter
    hr = DxgiFactory->EnumAdapterByLuid(AdapterLuid, IID_PPV_ARGS(&Adapter));
    if (FAILED(hr))
    {
        return hr;
    }

    // Create a D3D device using the render adapter. BGRA support is required by the WHQL test suite.
    hr = D3D11CreateDevice(Adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &Device, nullptr, &DeviceContext);
    if (FAILED(hr))
    {
        // If creating the D3D device failed, it's possible the render GPU was lost (e.g. detachable GPU) or else the
        // system is in a transient state.
        return hr;
    }

    return S_OK;
}

#pragma endregion

#pragma region SwapChainProcessor

SwapChainProcessor::SwapChainProcessor(IDDCX_SWAPCHAIN hSwapChain, shared_ptr<Direct3DDevice> Device, HANDLE NewFrameEvent)
    : m_hSwapChain(hSwapChain), m_Device(Device), m_hAvailableBufferEvent(NewFrameEvent)
{
    m_hTerminateEvent.Attach(CreateEvent(nullptr, FALSE, FALSE, nullptr));

    // Immediately create and run the swap-chain processing thread, passing 'this' as the thread parameter
    m_hThread.Attach(CreateThread(nullptr, 0, RunThread, this, 0, nullptr));
}

SwapChainProcessor::~SwapChainProcessor()
{
    // Alert the swap-chain processing thread to terminate
    SetEvent(m_hTerminateEvent.Get());

    if (m_hThread.Get())
    {
        // Wait for the thread to terminate
        WaitForSingleObject(m_hThread.Get(), INFINITE);
    }
}

DWORD CALLBACK SwapChainProcessor::RunThread(LPVOID Argument)
{
    reinterpret_cast<SwapChainProcessor*>(Argument)->Run();
    return 0;
}

void SwapChainProcessor::Run()
{
    // For improved performance, make use of the Multimedia Class Scheduler Service, which will intelligently
    // prioritize this thread for improved throughput in high CPU-load scenarios.
    DWORD AvTask = 0;
    HANDLE AvTaskHandle = AvSetMmThreadCharacteristicsW(L"Distribution", &AvTask);

    RunCore();

    // Always delete the swap-chain object when swap-chain processing loop terminates in order to kick the system to
    // provide a new swap-chain if necessary.
    WdfObjectDelete((WDFOBJECT)m_hSwapChain);
    m_hSwapChain = nullptr;

    AvRevertMmThreadCharacteristics(AvTaskHandle);
}

void SwapChainProcessor::RunCore()
{
    // Get the DXGI device interface
    ComPtr<IDXGIDevice> DxgiDevice;
    HRESULT hr = m_Device->Device.As(&DxgiDevice);
    if (FAILED(hr))
    {
        return;
    }

    IDARG_IN_SWAPCHAINSETDEVICE SetDevice = {};
    SetDevice.pDevice = DxgiDevice.Get();

    hr = IddCxSwapChainSetDevice(m_hSwapChain, &SetDevice);
    if (FAILED(hr))
    {
        return;
    }

    // Acquire and release buffers in a loop
    for (;;)
    {
        ComPtr<IDXGIResource> AcquiredBuffer;

        // Ask for the next buffer from the producer
        IDARG_OUT_RELEASEANDACQUIREBUFFER Buffer = {};
        hr = IddCxSwapChainReleaseAndAcquireBuffer(m_hSwapChain, &Buffer);

        // AcquireBuffer immediately returns STATUS_PENDING if no buffer is yet available
        if (hr == E_PENDING)
        {
            // We must wait for a new buffer
            HANDLE WaitHandles [] =
            {
                m_hAvailableBufferEvent,
                m_hTerminateEvent.Get()
            };
            DWORD WaitResult = WaitForMultipleObjects(ARRAYSIZE(WaitHandles), WaitHandles, FALSE, 16);
            if (WaitResult == WAIT_OBJECT_0 || WaitResult == WAIT_TIMEOUT)
            {
                // We have a new buffer, so try the AcquireBuffer again
                continue;
            }
            else if (WaitResult == WAIT_OBJECT_0 + 1)
            {
                // We need to terminate
                break;
            }
            else
            {
                // The wait was cancelled or something unexpected happened
                hr = HRESULT_FROM_WIN32(WaitResult);
                break;
            }
        }
        else if (SUCCEEDED(hr))
        {
            // We have a new frame. The sender app captures this monitor with Desktop Duplication, so there is nothing
            // to do with the surface: release it at once and tell the OS it can prepare the next frame.
            AcquiredBuffer.Attach(Buffer.MetaData.pSurface);
            AcquiredBuffer.Reset();

            hr = IddCxSwapChainFinishedProcessingFrame(m_hSwapChain);
            if (FAILED(hr))
            {
                break;
            }
        }
        else
        {
            // The swap-chain was likely abandoned (e.g. DXGI_ERROR_ACCESS_LOST), so exit the processing loop
            break;
        }
    }
}

#pragma endregion

#pragma region IndirectDeviceContext

IndirectDeviceContext::IndirectDeviceContext(_In_ WDFDEVICE WdfDevice) :
    m_WdfDevice(WdfDevice)
{
    m_Adapter = {};
    m_Record = CreateRecord(WdfDevice);
}

IndirectDeviceContext::~IndirectDeviceContext()
{
    DropRecord(m_Record);
}

void IndirectDeviceContext::InitAdapter()
{
    IDDCX_ADAPTER_CAPS AdapterCaps = {};
    AdapterCaps.Size = sizeof(AdapterCaps);

    // Declare basic feature support for the adapter (required)
    AdapterCaps.MaxMonitorsSupported = 1;
    AdapterCaps.EndPointDiagnostics.Size = sizeof(AdapterCaps.EndPointDiagnostics);
    AdapterCaps.EndPointDiagnostics.GammaSupport = IDDCX_FEATURE_IMPLEMENTATION_NONE;
    AdapterCaps.EndPointDiagnostics.TransmissionType = IDDCX_TRANSMISSION_TYPE_WIRED_OTHER;

    // Device strings for telemetry (required)
    AdapterCaps.EndPointDiagnostics.pEndPointFriendlyName = L"Panelin5K Virtual Display";
    AdapterCaps.EndPointDiagnostics.pEndPointManufacturerName = L"Panelin5K";
    AdapterCaps.EndPointDiagnostics.pEndPointModelName = L"Panelin5K Virtual Display";

    // Declare your hardware and firmware versions (required)
    IDDCX_ENDPOINT_VERSION Version = {};
    Version.Size = sizeof(Version);
    Version.MajorVer = 1;
    AdapterCaps.EndPointDiagnostics.pFirmwareVersion = &Version;
    AdapterCaps.EndPointDiagnostics.pHardwareVersion = &Version;

    // Initialize a WDF context that can store a pointer to the device context object
    WDF_OBJECT_ATTRIBUTES Attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&Attr, IndirectDeviceContextWrapper);

    IDARG_IN_ADAPTER_INIT AdapterInit = {};
    AdapterInit.WdfDevice = m_WdfDevice;
    AdapterInit.pCaps = &AdapterCaps;
    AdapterInit.ObjectAttributes = &Attr;

    // Start the initialization of the adapter, which will trigger the AdapterFinishInit callback later
    IDARG_OUT_ADAPTER_INIT AdapterInitOut;
    NTSTATUS Status = IddCxAdapterInitAsync(&AdapterInit, &AdapterInitOut);
    P5kLog("InitAdapter: IddCxAdapterInitAsync 0x%08lx", Status);

    if (NT_SUCCESS(Status))
    {
        // Store a reference to the WDF adapter handle
        m_Adapter = AdapterInitOut.AdapterObject;

        // Store the device context object into the WDF object context
        auto* pContext = WdfObjectGet_IndirectDeviceContextWrapper(AdapterInitOut.AdapterObject);
        pContext->pContext = this;
    }
}

void IndirectDeviceContext::FinishInit()
{
    WDF_OBJECT_ATTRIBUTES Attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&Attr, IndirectMonitorContextWrapper);

    // The monitor is "plugged in" as soon as the adapter is ready: the device itself only exists while a session runs.
    IDDCX_MONITOR_INFO MonitorInfo = {};
    MonitorInfo.Size = sizeof(MonitorInfo);
    MonitorInfo.MonitorType = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL;
    MonitorInfo.ConnectorIndex = 0;

    MonitorInfo.MonitorDescription.Size = sizeof(MonitorInfo.MonitorDescription);
    MonitorInfo.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    MonitorInfo.MonitorDescription.DataSize = sizeof(m_Record->Edid);
    MonitorInfo.MonitorDescription.pData = m_Record->Edid;

    // The monitor is not a permanent part of this device; a fresh container id keeps Windows from tying it to anything else.
    CoCreateGuid(&MonitorInfo.MonitorContainerId);

    IDARG_IN_MONITORCREATE MonitorCreate = {};
    MonitorCreate.ObjectAttributes = &Attr;
    MonitorCreate.pMonitorInfo = &MonitorInfo;

    // Create a monitor object with the specified monitor descriptor
    IDARG_OUT_MONITORCREATE MonitorCreateOut;
    NTSTATUS Status = IddCxMonitorCreate(m_Adapter, &MonitorCreate, &MonitorCreateOut);
    P5kLog("FinishInit: IddCxMonitorCreate 0x%08lx", Status);
    if (NT_SUCCESS(Status))
    {
        // Create a new monitor context object and attach it to the Idd monitor object
        auto* pMonitorContextWrapper = WdfObjectGet_IndirectMonitorContextWrapper(MonitorCreateOut.MonitorObject);
        pMonitorContextWrapper->pContext = new IndirectMonitorContext(MonitorCreateOut.MonitorObject, m_Record);

        // Tell the OS that the monitor has been plugged in
        IDARG_OUT_MONITORARRIVAL ArrivalOut;
        Status = IddCxMonitorArrival(MonitorCreateOut.MonitorObject, &ArrivalOut);
        P5kLog("FinishInit: IddCxMonitorArrival 0x%08lx", Status);
    }
}

IndirectMonitorContext::IndirectMonitorContext(_In_ IDDCX_MONITOR Monitor, shared_ptr<DeviceRecord> Rec) :
    Record(Rec), m_Monitor(Monitor)
{
}

IndirectMonitorContext::~IndirectMonitorContext()
{
    m_ProcessingThread.reset();
}

void IndirectMonitorContext::AssignSwapChain(IDDCX_SWAPCHAIN SwapChain, LUID RenderAdapter, HANDLE NewFrameEvent)
{
    m_ProcessingThread.reset();

    auto Device = make_shared<Direct3DDevice>(RenderAdapter);
    if (FAILED(Device->Init()))
    {
        // It's important to delete the swap-chain if D3D initialization fails, so that the OS knows to generate a new
        // swap-chain and try again.
        WdfObjectDelete(SwapChain);
    }
    else
    {
        // Create a new swap-chain processing thread
        m_ProcessingThread.reset(new SwapChainProcessor(SwapChain, Device, NewFrameEvent));
    }
}

void IndirectMonitorContext::UnassignSwapChain()
{
    // Stop processing the last swap-chain
    m_ProcessingThread.reset();
}

#pragma endregion

#pragma region DDI Callbacks

_Use_decl_annotations_
NTSTATUS P5kAdapterInitFinished(IDDCX_ADAPTER AdapterObject, const IDARG_IN_ADAPTER_INIT_FINISHED* pInArgs)
{
    // This is called when the OS has finished setting up the adapter for use by the IddCx driver. It's now possible
    // to report attached monitors.
    auto* pDeviceContextWrapper = WdfObjectGet_IndirectDeviceContextWrapper(AdapterObject);
    P5kLog("AdapterInitFinished: 0x%08lx", pInArgs->AdapterInitStatus);
    if (NT_SUCCESS(pInArgs->AdapterInitStatus))
    {
        pDeviceContextWrapper->pContext->FinishInit();
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kAdapterCommitModes(IDDCX_ADAPTER AdapterObject, const IDARG_IN_COMMITMODES* pInArgs)
{
    UNREFERENCED_PARAMETER(AdapterObject);
    UNREFERENCED_PARAMETER(pInArgs);

    // Nothing to reconfigure: the swap chain is taken care of by IddCx.
    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kParseMonitorDescription(const IDARG_IN_PARSEMONITORDESCRIPTION* pInArgs, IDARG_OUT_PARSEMONITORDESCRIPTION* pOutArgs)
{
    // The EDID is ours: find the device it belongs to and report that device's modes.
    auto Rec = FindRecordByEdid(pInArgs->MonitorDescription.pData, pInArgs->MonitorDescription.DataSize);
    P5kLog("ParseMonitorDescription: %u bytes, %s, buffer %u", pInArgs->MonitorDescription.DataSize, Rec ? "ours" : "not ours",
        pInArgs->MonitorModeBufferInputCount);
    if (!Rec)
    {
        return STATUS_INVALID_PARAMETER;
    }

    const UINT Count = (UINT) Rec->Modes.size();
    pOutArgs->MonitorModeBufferOutputCount = Count;

    if (pInArgs->MonitorModeBufferInputCount < Count)
    {
        // Return success if there was no buffer, since the caller was only asking for a count of modes
        return (pInArgs->MonitorModeBufferInputCount > 0) ? STATUS_BUFFER_TOO_SMALL : STATUS_SUCCESS;
    }

    for (UINT i = 0; i < Count; i++)
    {
        pInArgs->pMonitorModes[i] = CreateIddCxMonitorMode(Rec->Modes[i].width, Rec->Modes[i].height, Rec->Modes[i].hz,
            IDDCX_MONITOR_MODE_ORIGIN_MONITORDESCRIPTOR);
    }

    // The preferred mode is the first one
    pOutArgs->PreferredMonitorModeIdx = 0;
    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kMonitorGetDefaultModes(IDDCX_MONITOR MonitorObject, const IDARG_IN_GETDEFAULTDESCRIPTIONMODES* pInArgs, IDARG_OUT_GETDEFAULTDESCRIPTIONMODES* pOutArgs)
{
    // Only called for monitors without an EDID; ours always has one. Report the monitor's own modes anyway.
    auto* pMonitorContextWrapper = WdfObjectGet_IndirectMonitorContextWrapper(MonitorObject);
    const auto& Modes = pMonitorContextWrapper->pContext->Record->Modes;
    const UINT Count = (UINT) Modes.size();

    if (pInArgs->DefaultMonitorModeBufferInputCount == 0)
    {
        pOutArgs->DefaultMonitorModeBufferOutputCount = Count;
    }
    else
    {
        if (pInArgs->DefaultMonitorModeBufferInputCount < Count) return STATUS_BUFFER_TOO_SMALL;
        for (UINT i = 0; i < Count; i++)
        {
            pInArgs->pDefaultMonitorModes[i] = CreateIddCxMonitorMode(Modes[i].width, Modes[i].height, Modes[i].hz, IDDCX_MONITOR_MODE_ORIGIN_DRIVER);
        }
        pOutArgs->DefaultMonitorModeBufferOutputCount = Count;
        pOutArgs->PreferredMonitorModeIdx = 0;
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kMonitorQueryModes(IDDCX_MONITOR MonitorObject, const IDARG_IN_QUERYTARGETMODES* pInArgs, IDARG_OUT_QUERYTARGETMODES* pOutArgs)
{
    // The modes the device can scan out: exactly the monitor's. (The OS reports the intersection of monitor and target modes.)
    auto* pMonitorContextWrapper = WdfObjectGet_IndirectMonitorContextWrapper(MonitorObject);
    const auto& Modes = pMonitorContextWrapper->pContext->Record->Modes;

    vector<IDDCX_TARGET_MODE> TargetModes;
    for (const auto& M : Modes) TargetModes.push_back(CreateIddCxTargetMode(M.width, M.height, M.hz));

    pOutArgs->TargetModeBufferOutputCount = (UINT) TargetModes.size();

    if (pInArgs->TargetModeBufferInputCount >= TargetModes.size())
    {
        copy(TargetModes.begin(), TargetModes.end(), pInArgs->pTargetModes);
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kMonitorAssignSwapChain(IDDCX_MONITOR MonitorObject, const IDARG_IN_SETSWAPCHAIN* pInArgs)
{
    P5kLog("AssignSwapChain");
    auto* pMonitorContextWrapper = WdfObjectGet_IndirectMonitorContextWrapper(MonitorObject);
    pMonitorContextWrapper->pContext->AssignSwapChain(pInArgs->hSwapChain, pInArgs->RenderAdapterLuid, pInArgs->hNextSurfaceAvailable);
    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS P5kMonitorUnassignSwapChain(IDDCX_MONITOR MonitorObject)
{
    auto* pMonitorContextWrapper = WdfObjectGet_IndirectMonitorContextWrapper(MonitorObject);
    pMonitorContextWrapper->pContext->UnassignSwapChain();
    return STATUS_SUCCESS;
}

#pragma endregion
