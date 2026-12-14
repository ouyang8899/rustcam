#pragma once

#include <QList>
#include <QString>
#include <cstdint>

#include "CoreExport.h"

namespace rustcam {
namespace PlayerEngine {

/// 渲染类型。取值与 BridgePlayer::VideoRenderType 一致。
enum RenderType : uint16_t {
    RenderTypeD3D = 1,
    RenderTypeVulkan = 2,
    RenderTypeEgl = 4,
    RenderTypeAuto = 7,
};

/// 视频流解析类型。取值与 BridgePlayer::VideoDecodeType 一致。
enum DecodeType : uint16_t {
    DecodeTypeSoftware = 1,
    DecodeTypeHardware = 2,
    DecodeTypeAuto = 3,
};

/// 一个可选项：value 是 SDK 约定的数值，label 是界面文案。
struct RUSTCAM_CORE_API Option {
    uint16_t value;
    QString label;
};

/// 渲染类型的全部可选项。
/// d3dAvailable 表示该平台是否提供 Direct3D：Direct3D 只有 Windows 才有。
RUSTCAM_CORE_API QList<Option> renderTypeOptions(bool d3dAvailable);

/// 当前平台的渲染类型可选项。
RUSTCAM_CORE_API QList<Option> renderTypeOptions();

/// 视频流解析类型的全部可选项。
RUSTCAM_CORE_API QList<Option> decodeTypeOptions();

/// 从指定配置键读取渲染类型，缺失或非法时回退到自动。
RUSTCAM_CORE_API uint16_t readRenderType(const QString& configKey);

/// 把渲染类型写入指定配置键。
RUSTCAM_CORE_API void writeRenderType(const QString& configKey, uint16_t value);

/// 从指定配置键读取视频流解析类型，缺失或非法时回退到自动。
RUSTCAM_CORE_API uint16_t readDecodeType(const QString& configKey);

/// 把视频流解析类型写入指定配置键。
RUSTCAM_CORE_API void writeDecodeType(const QString& configKey, uint16_t value);

/// 本地配置里的渲染类型。
RUSTCAM_CORE_API uint16_t renderType();

/// 保存渲染类型到本地配置。
RUSTCAM_CORE_API void setRenderType(uint16_t value);

/// 本地配置里的视频流解析类型。
RUSTCAM_CORE_API uint16_t decodeType();

/// 保存视频流解析类型到本地配置。
RUSTCAM_CORE_API void setDecodeType(uint16_t value);

}
}
