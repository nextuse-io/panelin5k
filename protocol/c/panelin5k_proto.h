/* Panelin5K wire protocol v1 — binary structures (see PROTOCOL.md).
 * All multi-byte fields are little-endian. Structs are packed and size-asserted.
 * Shared by linux/receiver (C render path) and macos/sender (Swift bridging). */
#ifndef PANELIN5K_PROTO_H
#define PANELIN5K_PROTO_H

#include <stdint.h>

#define PL_PROTO_VERSION 1u

#define PL_PORT_CONTROL 47800u
#define PL_PORT_VIDEO   47801u
#define PL_PORT_AUDIO   47802u
#define PL_PORT_FILES   47803u
#define PL_MDNS_SERVICE "_panelin5k._tcp"

#define PL_CONTROL_MAX_LEN   (1u << 20)   /* 1 MiB JSON */
#define PL_PART_MAX_PAYLOAD  (64u << 20)  /* 64 MiB */

/* channel hello (64 B) */
#define PL_CHAN_MAGIC "PLCHAN01"
enum { PL_CHANNEL_VIDEO = 1, PL_CHANNEL_AUDIO = 2, PL_CHANNEL_MIC = 3, PL_CHANNEL_CAMERA = 4, PL_CHANNEL_FILES = 5 };

typedef struct __attribute__((packed)) {
    char     magic[8];        /* "PLCHAN01" */
    uint8_t  channel;
    uint8_t  stripe_index;
    uint8_t  stripe_count;
    uint8_t  reserved[5];
    uint8_t  session_id[16];
    uint8_t  token[32];
} pl_channel_hello;

/* video frame part header (64 B) */
#define PL_FRAME_MAGIC "PLFR"
enum { PL_KIND_RECTS = 1, PL_KIND_HEVC_PARAMS = 2, PL_KIND_HEVC_AU = 3 };
enum { PL_FLAG_FULL = 1u << 0, PL_FLAG_REFINE = 1u << 1, PL_FLAG_IDR = 1u << 2 };

typedef struct __attribute__((packed)) {
    char     magic[4];        /* "PLFR" */
    uint8_t  version;
    uint8_t  kind;
    uint16_t flags;
    uint64_t seq;
    uint64_t capture_ts_ns;
    uint64_t send_ts_ns;
    uint16_t canvas_w;
    uint16_t canvas_h;
    uint16_t part_index;
    uint16_t part_count;
    uint16_t rect_count;
    uint16_t reserved0;
    uint32_t payload_len;
    uint8_t  reserved1[16];
} pl_frame_header;

/* rect descriptor (16 B), followed immediately by data_len bytes */
enum { PL_FMT_NV12 = 1, PL_FMT_BGRA8 = 2, PL_FMT_P010 = 3 };

typedef struct __attribute__((packed)) {
    uint16_t x, y, w, h;
    uint8_t  format;
    uint8_t  reserved[3];
    uint32_t data_len;
} pl_rect_desc;

/* audio packet header (32 B) */
#define PL_AUDIO_MAGIC "PLAU"
enum { PL_AUDIO_S16LE = 1, PL_AUDIO_F32LE = 2 };

typedef struct __attribute__((packed)) {
    char     magic[4];        /* "PLAU" */
    uint8_t  version;
    uint8_t  format;
    uint8_t  channels;
    uint8_t  reserved;
    uint32_t sample_rate;
    uint32_t seq;
    uint32_t frames;
    uint64_t capture_ts_ns;
    uint32_t payload_len;
} pl_audio_header;

/* camera frame header (32 B) */
#define PL_CAMERA_MAGIC "PLCM"
enum { PL_CAMERA_MJPEG = 1 };

typedef struct __attribute__((packed)) {
    char     magic[4];        /* "PLCM" */
    uint8_t  version;
    uint8_t  codec;
    uint8_t  reserved0[2];
    uint16_t width;
    uint16_t height;
    uint32_t seq;
    uint32_t reserved1;
    uint64_t capture_ts_ns;
    uint32_t payload_len;
} pl_camera_header;

/* files connection (PROTOCOL.md §5.7): every record is [u32 LE length][payload].
 * payload[0] is the kind: 0 = JSON control message, 1 = file data
 * ([u32 file_id][u64 offset][u32 data_len] header + data bytes). */
#define PL_FILE_MAX_DATA (4u << 20)          /* data_len per record */
#define PL_FILE_WINDOW   (8u << 20)          /* unacked data per connection (flow control) */
enum { PL_FILE_KIND_JSON = 0, PL_FILE_KIND_DATA = 1 };

typedef struct __attribute__((packed)) {
    uint32_t file_id;
    uint64_t offset;
    uint32_t data_len;
} pl_file_data_header;

_Static_assert(sizeof(pl_camera_header) == 32, "pl_camera_header size");
_Static_assert(sizeof(pl_file_data_header) == 16, "pl_file_data_header size");
_Static_assert(sizeof(pl_channel_hello) == 64, "pl_channel_hello size");
_Static_assert(sizeof(pl_frame_header)  == 64, "pl_frame_header size");
_Static_assert(sizeof(pl_rect_desc)     == 16, "pl_rect_desc size");
_Static_assert(sizeof(pl_audio_header)  == 32, "pl_audio_header size");

#endif /* PANELIN5K_PROTO_H */
