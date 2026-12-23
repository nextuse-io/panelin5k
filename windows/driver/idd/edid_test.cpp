// SPDX-License-Identifier: MS-PL
// Builds without the WDK: cl /EHsc /W4 edid_test.cpp && edid_test.exe   (tools/build-driver.ps1 -Test runs it)
#include "Edid.h"
#include <stdio.h>
#include <stdlib.h>

static int failures = 0;
#define CHECK(c) do { if (!(c)) { printf("FAIL line %d: %s\n", __LINE__, #c); failures++; } } while (0)

int main() {
    uint8_t e[128];
    // The iMac 5K: 5120x2880 at 218 ppi is about 596.6 x 335.6 mm.
    p5k::BuildEdid({ 5120, 2880, 218, 0x1234ABCD }, e);
    uint32_t sum = 0;
    for (int i = 0; i < 128; i++) sum += e[i];
    CHECK((sum & 0xFF) == 0);                                   // checksum
    CHECK(e[0] == 0 && e[1] == 0xFF && e[6] == 0xFF && e[7] == 0);  // header
    CHECK(e[18] == 1 && e[19] == 4);                            // EDID 1.4
    CHECK(e[21] == 60 && e[22] == 34);                          // cm
    const uint8_t* d = e + 54;
    uint32_t w_mm = d[12] | ((d[14] >> 4) << 8), h_mm = d[13] | ((d[14] & 0xF) << 8);
    CHECK(w_mm == 597 && h_mm == 336);                          // mm in the timing descriptor
    uint32_t hact = d[2] | ((d[4] >> 4) << 8), vact = d[5] | ((d[7] >> 4) << 8);
    CHECK(hact == 1920 && vact == 1080);
    CHECK(d[1] << 8 | d[0]);                                    // pixel clock present
    CHECK(e[72 + 3] == 0xFC && memcmp(e + 77, "Panelin5K\n", 10) == 0);  // name
    CHECK(e[90 + 3] == 0xFD);
    CHECK(e[108 + 3] == 0xFF && memcmp(e + 113, "P5K1234ABCD\n", 12) == 0); // serial text
    CHECK(e[12] == 0xCD && e[15] == 0x12);                      // serial, little endian
    // Different serial => different bytes (the driver tells monitors apart by comparing blocks).
    uint8_t f[128];
    p5k::BuildEdid({ 5120, 2880, 218, 0x1234ABCE }, f);
    CHECK(memcmp(e, f, 128) != 0);
    // Extremes stay in range.
    p5k::BuildEdid({ 16384, 9000, 0, 1 }, e);
    sum = 0; for (int i = 0; i < 128; i++) sum += e[i];
    CHECK((sum & 0xFF) == 0);
    CHECK(p5k::MmFromPx(1, 10000) == 1);
    printf(failures ? "%d failure(s)\n" : "edid ok\n", failures);
    return failures ? 1 : 0;
}
