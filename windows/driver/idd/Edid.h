// SPDX-License-Identifier: MS-PL
// EDID 1.4 base block generator for the virtual Panelin5K monitor. Header-only and OS independent so it
// can be tested without the WDK (edid_test.cpp).
//
// What matters to Windows: the physical size (bytes 21/22 in cm, and in mm in the preferred timing), which
// decides the recommended scaling, and a unique serial number per monitor. The timing in the descriptor is a
// placeholder 1920x1080@60 because a 5K60 pixel clock does not fit the 16-bit field of a base-block timing; the
// driver reports the real modes itself (EvtIddCxParseMonitorDescription), the EDID only identifies the monitor.
#pragma once
#include <stdint.h>
#include <string.h>

namespace p5k {

struct EdidInput {
    uint32_t width_px, height_px;   // preferred mode, for the physical size
    uint32_t ppi;                   // pixels per inch of the real panel
    uint32_t serial;                // unique per monitor instance
};

inline uint32_t MmFromPx(uint32_t px, uint32_t ppi) {
    if (ppi == 0) ppi = 96;
    uint64_t mm = ((uint64_t)px * 254 + (uint64_t)ppi * 5) / ((uint64_t)ppi * 10); // px * 25.4 / ppi, rounded
    return mm < 1 ? 1 : (mm > 4095 ? 4095 : (uint32_t)mm);
}

inline void PutDescriptorText(uint8_t* d, uint8_t tag, const char* text) {
    d[0] = d[1] = d[2] = 0; d[3] = tag; d[4] = 0;
    size_t n = strlen(text);
    if (n > 13) n = 13;
    memcpy(d + 5, text, n);
    size_t i = n;
    if (i < 13) d[5 + i++] = 0x0A;
    for (; i < 13; i++) d[5 + i] = 0x20;
}

inline void BuildEdid(const EdidInput& in, uint8_t out[128]) {
    memset(out, 0, 128);
    static const uint8_t header[8] = { 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00 };
    memcpy(out, header, 8);
    const uint16_t mfg = (uint16_t)((16 << 10) | (14 << 5) | 12);  // "PNL"
    out[8] = (uint8_t)(mfg >> 8); out[9] = (uint8_t)(mfg & 0xFF);
    out[10] = 0x01; out[11] = 0x51;                                // product code 0x5101
    out[12] = (uint8_t)(in.serial); out[13] = (uint8_t)(in.serial >> 8); out[14] = (uint8_t)(in.serial >> 16); out[15] = (uint8_t)(in.serial >> 24);
    out[16] = 1;  out[17] = 36;                                    // week 1 of 2026
    out[18] = 1;  out[19] = 4;                                     // EDID 1.4
    out[20] = 0xA5;                                                // digital, 8 bit, DisplayPort
    const uint32_t wmm = MmFromPx(in.width_px, in.ppi), hmm = MmFromPx(in.height_px, in.ppi);
    out[21] = (uint8_t)((wmm + 5) / 10 > 255 ? 255 : (wmm + 5) / 10); // cm
    out[22] = (uint8_t)((hmm + 5) / 10 > 255 ? 255 : (hmm + 5) / 10);
    out[23] = 0x78;                                                // gamma 2.2
    out[24] = 0x06;                                                // sRGB, preferred timing is the first descriptor
    static const uint8_t chroma[10] = { 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54 }; // sRGB primaries
    memcpy(out + 25, chroma, 10);
    for (int i = 0; i < 8; i++) { out[38 + 2 * i] = 0x01; out[39 + 2 * i] = 0x01; } // standard timings: unused

    // Preferred timing descriptor: CEA 1920x1080@60 (148.5 MHz), real physical size in mm.
    uint8_t* d = out + 54;
    const uint32_t clock = 14850, hact = 1920, hblank = 280, vact = 1080, vblank = 45, hfp = 88, hsw = 44, vfp = 4, vsw = 5;
    d[0] = (uint8_t)(clock & 0xFF); d[1] = (uint8_t)(clock >> 8);
    d[2] = (uint8_t)(hact & 0xFF); d[3] = (uint8_t)(hblank & 0xFF); d[4] = (uint8_t)(((hact >> 8) << 4) | (hblank >> 8));
    d[5] = (uint8_t)(vact & 0xFF); d[6] = (uint8_t)(vblank & 0xFF); d[7] = (uint8_t)(((vact >> 8) << 4) | (vblank >> 8));
    d[8] = (uint8_t)(hfp & 0xFF); d[9] = (uint8_t)(hsw & 0xFF);
    d[10] = (uint8_t)(((vfp & 0xF) << 4) | (vsw & 0xF));
    d[11] = (uint8_t)(((hfp >> 8) << 6) | ((hsw >> 8) << 4) | ((vfp >> 4) << 2) | (vsw >> 4));
    d[12] = (uint8_t)(wmm & 0xFF); d[13] = (uint8_t)(hmm & 0xFF); d[14] = (uint8_t)(((wmm >> 8) << 4) | (hmm >> 8));
    d[17] = 0x1E;                                                  // digital separate sync, positive

    PutDescriptorText(out + 72, 0xFC, "Panelin5K");               // monitor name
    uint8_t* r = out + 90;                                         // range limits
    r[3] = 0xFD; r[5] = 24; r[6] = 75; r[7] = 30; r[8] = 200; r[9] = 0xFF; r[10] = 0x00; r[11] = 0x0A;
    for (int i = 12; i < 18; i++) r[i] = 0x20;
    char sn[16];
    sn[0] = 'P'; sn[1] = '5'; sn[2] = 'K';
    for (int i = 0; i < 8; i++) sn[3 + i] = "0123456789ABCDEF"[(in.serial >> (28 - 4 * i)) & 0xF];
    sn[11] = 0;
    PutDescriptorText(out + 108, 0xFF, sn);                        // serial number text
    out[126] = 0;                                                  // no extension blocks
    uint8_t sum = 0;
    for (int i = 0; i < 127; i++) sum = (uint8_t)(sum + out[i]);
    out[127] = (uint8_t)(0x100 - sum);
}

} // namespace p5k
