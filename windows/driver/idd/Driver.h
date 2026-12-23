// SPDX-License-Identifier: MS-PL
// Panelin5K indirect display driver (UMDF 2, IddCx).
// Derived from Microsoft's IddSampleDriver (Windows-driver-samples, video/IndirectDisplay), Microsoft Public
// License (MS-PL): see NOTICE-MS-PL.txt. Copyright (c) Microsoft Corporation for the original parts.
#pragma once

#define NOMINMAX
#include <windows.h>
#include <bugcodes.h>
#include <wudfwdm.h>
#include <wdf.h>
#include <iddcx.h>

#include <dxgi1_5.h>
#include <d3d11_2.h>
#include <avrt.h>
#include <wrl.h>

#include <memory>
#include <vector>

#include "p5k_idd_params.h"

namespace Microsoft
{
    namespace WRL
    {
        namespace Wrappers
        {
            // Adds a wrapper for thread handles to the existing set of WRL handle wrapper classes
            typedef HandleT<HandleTraits::HANDLENullTraits> Thread;
        }
    }
}

namespace Panelin5K
{
    /// Per-device data: the parameters the app passed and the EDID built from them. Shared by the device
    /// context, the monitor context and a process-wide list that the monitor-description callbacks search
    /// (they receive no device handle, only the EDID bytes).
    struct DeviceRecord
    {
        P5kIddParams Params;
        BYTE Edid[128];
        std::vector<P5kIddMode> Modes;   // preferred first
    };

    /// Manages the creation and lifetime of a Direct3D render device.
    struct Direct3DDevice
    {
        Direct3DDevice(LUID AdapterLuid);
        Direct3DDevice();
        HRESULT Init();

        LUID AdapterLuid;
        Microsoft::WRL::ComPtr<IDXGIFactory5> DxgiFactory;
        Microsoft::WRL::ComPtr<IDXGIAdapter1> Adapter;
        Microsoft::WRL::ComPtr<ID3D11Device> Device;
        Microsoft::WRL::ComPtr<ID3D11DeviceContext> DeviceContext;
    };

    /// Manages a thread that consumes buffers from an indirect display swap-chain object. The frames are not
    /// copied here: the sender captures the monitor through Desktop Duplication, so this only keeps the
    /// swap chain draining.
    class SwapChainProcessor
    {
    public:
        SwapChainProcessor(IDDCX_SWAPCHAIN hSwapChain, std::shared_ptr<Direct3DDevice> Device, HANDLE NewFrameEvent);
        ~SwapChainProcessor();

    private:
        static DWORD CALLBACK RunThread(LPVOID Argument);

        void Run();
        void RunCore();

        IDDCX_SWAPCHAIN m_hSwapChain;
        std::shared_ptr<Direct3DDevice> m_Device;
        HANDLE m_hAvailableBufferEvent;
        Microsoft::WRL::Wrappers::Thread m_hThread;
        Microsoft::WRL::Wrappers::Event m_hTerminateEvent;
    };

    /// One device = one session = one monitor.
    class IndirectDeviceContext
    {
    public:
        IndirectDeviceContext(_In_ WDFDEVICE WdfDevice);
        virtual ~IndirectDeviceContext();

        void InitAdapter();
        void FinishInit();

    protected:
        WDFDEVICE m_WdfDevice;
        IDDCX_ADAPTER m_Adapter;
        std::shared_ptr<DeviceRecord> m_Record;
    };

    class IndirectMonitorContext
    {
    public:
        IndirectMonitorContext(_In_ IDDCX_MONITOR Monitor, std::shared_ptr<DeviceRecord> Record);
        virtual ~IndirectMonitorContext();

        void AssignSwapChain(IDDCX_SWAPCHAIN SwapChain, LUID RenderAdapter, HANDLE NewFrameEvent);
        void UnassignSwapChain();

        std::shared_ptr<DeviceRecord> Record;

    private:
        IDDCX_MONITOR m_Monitor;
        std::unique_ptr<SwapChainProcessor> m_ProcessingThread;
    };
}
