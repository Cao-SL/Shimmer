// LibRaw 的薄包装：只暴露解码子进程需要的几步，所有 C++ 异常都在这里拦住。
// 返回值：0 成功；LibRaw 的负数错误码；SR_E_* 是包装自己的错误码。
// 改写自技术验证 prototypes/tech-validation/crates/tv-raw-sys（ARCH-20261216-03）。
#include <cstdint>
#include <cstring>
#include <new>

#include "libraw/libraw.h"

#ifdef _MSC_VER
#include <crtdbg.h>
#include <stdlib.h>
#endif

enum {
  SR_E_EXCEPTION = -200001,     // LibRaw 漏出来的异常
  SR_E_COLORS = -200002,        // 处理结果不是 1 或 3 个通道
  SR_E_BUFFER = -200003,        // 调用方给的缓冲区大小不对
  SR_E_THUMB_FORMAT = -200004,  // 预览图不是 JPEG
};

typedef int (*sr_progress)(void *user, const char *stage, int iteration, int expected);

struct SrRaw {
  LibRaw lib;
  sr_progress progress;
  void *user;
};

namespace {

int on_progress(void *data, enum LibRaw_progress stage, int iteration, int expected) {
  SrRaw *raw = static_cast<SrRaw *>(data);
  return raw->progress(raw->user, LibRaw::strprogress(stage), iteration, expected);
}

// LibRaw 默认把数据错误打印到 stderr，这里改成不输出，错误数另外读取。
void on_data_error(void *, const char *, INT64) {}

template <typename F>
int guarded(F f) {
  try {
    return f();
  } catch (const std::bad_alloc &) {
    return LIBRAW_UNSUFFICIENT_MEMORY;
  } catch (...) {
    return SR_E_EXCEPTION;
  }
}

}  // namespace

extern "C" {

struct SrRawInfo {
  char make[64];
  char model[64];
  char decoder[64];
  uint32_t raw_width, raw_height;
  uint32_t width, height;
  int32_t flip;
  uint32_t colors;
  uint32_t is_xtrans;
  uint32_t data_errors;
  uint32_t process_warnings;
  // 处理时实际用的白平衡系数（按 dcraw 的规则归一化），R、G、B、G2
  float pre_mul[4];
  // 文件里记录的拍摄白平衡系数，没有时为 0
  float cam_mul[4];
  // 相机 RGB → 线性 sRGB（D65），每行和为 1
  float rgb_cam[3][4];
  // XYZ（D65）→ 相机 RGB，未归一化；全 0 表示没有这台相机的色彩矩阵
  float cam_xyz[4][3];
};

// 让 abort()、assert 和 CRT 检查直接结束进程，不弹窗、不生成错误报告。
void sr_raw_quiet_abort() {
#ifdef _MSC_VER
  _set_error_mode(_OUT_TO_STDERR);
  _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
#endif
}

SrRaw *sr_raw_new(sr_progress progress, void *user, uint32_t max_raw_memory_mb) {
  try {
    SrRaw *raw = new SrRaw();
    raw->progress = progress;
    raw->user = user;
    raw->lib.set_progress_handler(on_progress, raw);
    raw->lib.set_dataerror_handler(on_data_error, nullptr);
    raw->lib.imgdata.rawparams.max_raw_memory_mb = max_raw_memory_mb;
    return raw;
  } catch (...) {
    return nullptr;
  }
}

void sr_raw_free(SrRaw *raw) {
  try {
    delete raw;
  } catch (...) {
  }
}

// data 在 sr_raw_free 之前必须一直有效，LibRaw 不复制它。
int sr_raw_open(SrRaw *raw, const void *data, size_t len) {
  return guarded([&] { return raw->lib.open_buffer(data, len); });
}

void sr_raw_info(SrRaw *raw, SrRawInfo *out) {
  std::memset(out, 0, sizeof *out);
  const libraw_data_t &d = raw->lib.imgdata;
  std::memcpy(out->make, d.idata.make, sizeof d.idata.make);
  std::memcpy(out->model, d.idata.model, sizeof d.idata.model);
  out->make[63] = out->model[63] = 0;
  const char *name = raw->lib.unpack_function_name();
  if (name) std::strncpy(out->decoder, name, sizeof out->decoder - 1);
  out->raw_width = d.sizes.raw_width;
  out->raw_height = d.sizes.raw_height;
  out->width = d.sizes.width;
  out->height = d.sizes.height;
  out->flip = d.sizes.flip;
  out->colors = d.idata.colors;
  out->is_xtrans = d.idata.filters == LIBRAW_XTRANS;
  out->data_errors = raw->lib.error_count();
  out->process_warnings = d.process_warnings;
  std::memcpy(out->pre_mul, d.color.pre_mul, sizeof out->pre_mul);
  std::memcpy(out->cam_mul, d.color.cam_mul, sizeof out->cam_mul);
  std::memcpy(out->rgb_cam, d.color.rgb_cam, sizeof out->rgb_cam);
  std::memcpy(out->cam_xyz, d.color.cam_xyz, sizeof out->cam_xyz);
}

int sr_raw_unpack(SrRaw *raw) {
  return guarded([&] { return raw->lib.unpack(); });
}

// 去马赛克、拍摄白平衡，输出线性 Rec.2020（D65）16 位，不自动提亮，高光按 dcraw 的“剪切”处理。
// quality 见 LibRaw 的 user_qual。
int sr_raw_process(SrRaw *raw, int quality) {
  return guarded([&] {
    libraw_output_params_t &p = raw->lib.imgdata.params;
    p.use_camera_wb = 1;
    p.output_bps = 16;
    p.output_color = 8;  // Rec. 2020
    p.gamm[0] = 1.0;
    p.gamm[1] = 1.0;
    p.no_auto_bright = 1;
    p.highlight = 0;
    p.user_qual = quality;
    return raw->lib.dcraw_process();
  });
}

int sr_raw_image_size(SrRaw *raw, uint32_t *width, uint32_t *height) {
  return guarded([&] {
    int w = 0, h = 0, colors = 0, bps = 0;
    raw->lib.get_mem_image_format(&w, &h, &colors, &bps);
    if ((colors != 1 && colors != 3) || bps != 16) return int(SR_E_COLORS);
    *width = w;
    *height = h;
    return 0;
  });
}

// 写出 宽×高×3 个 16 位值（已按拍摄方向摆正）。单色图复制成三个相同通道。
int sr_raw_copy_rgb16(SrRaw *raw, uint16_t *dst, size_t bytes) {
  return guarded([&] {
    int w = 0, h = 0, colors = 0, bps = 0;
    raw->lib.get_mem_image_format(&w, &h, &colors, &bps);
    if ((colors != 1 && colors != 3) || bps != 16) return int(SR_E_COLORS);
    if (w <= 0 || h <= 0 || size_t(w) * size_t(h) * 6 != bytes) return int(SR_E_BUFFER);
    int rc = raw->lib.copy_mem_image(dst, w * 6, 0);
    if (rc != 0 || colors == 3) return rc;
    for (int y = 0; y < h; y++) {
      uint16_t *row = dst + size_t(y) * size_t(w) * 3;
      for (int x = w - 1; x >= 0; x--) row[x * 3] = row[x * 3 + 1] = row[x * 3 + 2] = row[x];
    }
    return 0;
  });
}

// 取内嵌 JPEG 预览。返回的指针在下一次调用或 sr_raw_free 之前有效。
int sr_raw_jpeg_preview(SrRaw *raw, const uint8_t **data, size_t *len, uint32_t *width,
                        uint32_t *height) {
  return guarded([&] {
    int rc = raw->lib.unpack_thumb();
    if (rc != 0) return rc;
    const libraw_thumbnail_t &t = raw->lib.imgdata.thumbnail;
    if (t.tformat != LIBRAW_THUMBNAIL_JPEG || !t.thumb) return int(SR_E_THUMB_FORMAT);
    *data = reinterpret_cast<const uint8_t *>(t.thumb);
    *len = t.tlength;
    *width = t.twidth;
    *height = t.theight;
    return 0;
  });
}

const char *sr_raw_strerror(int code) {
  switch (code) {
    case SR_E_EXCEPTION: return "unexpected C++ exception";
    case SR_E_COLORS: return "unsupported channel count";
    case SR_E_BUFFER: return "output buffer size mismatch";
    case SR_E_THUMB_FORMAT: return "preview is not JPEG";
    default: return LibRaw::strerror(code);
  }
}

const char *sr_raw_version() { return LibRaw::version(); }

uint32_t sr_raw_capabilities() { return LibRaw::capabilities(); }

}  // extern "C"
