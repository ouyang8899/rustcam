#include "PlayerEngineConfig.h"

#include "ConfigKeys.h"
#include "SystemConfig.h"

#include <QCoreApplication>
#include <QVariant>

namespace rustcam {
namespace PlayerEngine {

namespace {

QString label(const char* text)
{
    return QCoreApplication::translate("rustcam::PlayerEngine", text);
}

/// 配置里存的值是否是受支持的选项，不是就回退到自动。
bool isSupported(uint16_t value, const QList<Option>& options)
{
    for (const Option& option : options) {
        if (option.value == value) {
            return true;
        }
    }
    return false;
}

} // namespace

QList<Option> renderTypeOptions(bool d3dAvailable)
{
    QList<Option> options;
    if (d3dAvailable) {
        options.append({RenderTypeD3D, label("Direct3D (D3D)")});
    }
    options.append({RenderTypeVulkan, label("Vulkan")});
    options.append({RenderTypeEgl, label("EGL")});
    options.append({RenderTypeAuto, label("Auto")});
    return options;
}

QList<Option> renderTypeOptions()
{
#if defined(Q_OS_WIN)
    return renderTypeOptions(true);
#else
    // Direct3D is a Windows API: Linux must not offer it.
    return renderTypeOptions(false);
#endif
}

QList<Option> decodeTypeOptions()
{
    return {
        {DecodeTypeSoftware, label("Software Decode")},
        {DecodeTypeHardware, label("Hardware Decode")},
        {DecodeTypeAuto, label("Auto")},
    };
}

uint16_t readRenderType(const QString& configKey)
{
    const uint16_t value =
        static_cast<uint16_t>(SystemConfig::instance()->getValue(configKey).toUInt());
    if (isSupported(value, renderTypeOptions())) {
        return value;
    }
    return RenderTypeAuto;
}

void writeRenderType(const QString& configKey, uint16_t value)
{
    SystemConfig::instance()->setValue(configKey, static_cast<uint32_t>(value));
}

uint16_t readDecodeType(const QString& configKey)
{
    const uint16_t value =
        static_cast<uint16_t>(SystemConfig::instance()->getValue(configKey).toUInt());
    if (isSupported(value, decodeTypeOptions())) {
        return value;
    }
    return DecodeTypeAuto;
}

void writeDecodeType(const QString& configKey, uint16_t value)
{
    SystemConfig::instance()->setValue(configKey, static_cast<uint32_t>(value));
}

uint16_t renderType()
{
    return readRenderType(QString::fromLatin1(CFG_VIDEO_RENDER_TYPE));
}

void setRenderType(uint16_t value)
{
    writeRenderType(QString::fromLatin1(CFG_VIDEO_RENDER_TYPE), value);
}

uint16_t decodeType()
{
    return readDecodeType(QString::fromLatin1(CFG_VIDEO_DECODE_TYPE));
}

void setDecodeType(uint16_t value)
{
    writeDecodeType(QString::fromLatin1(CFG_VIDEO_DECODE_TYPE), value);
}

}
}
