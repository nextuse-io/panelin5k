// SPDX-License-Identifier: MS-PL
// Parameters the sender app passes to the Panelin5K indirect display driver when it creates the
// software device (SwDeviceCreate), as one binary device property. Shared by the driver and the app
// (the Rust side mirrors this layout in core/src/vdisplay.rs).
#pragma once
#include <stdint.h>

#define P5K_IDD_PARAMS_VERSION 1
#define P5K_IDD_MAX_MODES 16

#pragma pack(push, 1)
typedef struct P5kIddMode {
    uint32_t width;
    uint32_t height;
    uint32_t hz;
} P5kIddMode;

typedef struct P5kIddParams {
    uint32_t version;       // P5K_IDD_PARAMS_VERSION
    uint32_t width;         // preferred mode: the receiver's panel (hello_ack.display)
    uint32_t height;
    uint32_t hz;
    uint32_t ppi;           // physical pixels per inch of the receiver's panel: sets the EDID size, so Windows recommends the right scaling
    uint32_t mode_count;    // extra modes (resolution picker); the preferred mode is always offered first
    P5kIddMode modes[P5K_IDD_MAX_MODES];
} P5kIddParams;
#pragma pack(pop)

// Device property that carries P5kIddParams: {A1F3E3C2-5B1D-4C3E-9A55-50414E454C31}, pid 2, DEVPROP_TYPE_BINARY.
#define P5K_IDD_PARAMS_GUID_INIT { 0xa1f3e3c2, 0x5b1d, 0x4c3e, { 0x9a, 0x55, 0x50, 0x41, 0x4e, 0x45, 0x4c, 0x31 } }
#define P5K_IDD_PARAMS_PID 2

// Hardware ID of the software device (matches the INF).
#define P5K_IDD_HARDWARE_ID L"Panelin5KIdd"
