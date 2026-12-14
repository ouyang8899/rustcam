#include "SettingsWidget.h"
#include "core/App.h"
#include "core/PlayerEngineConfig.h"
#include "core/SystemConfig.h"
#include "core/ConfigKeys.h"
#include "core/PluginManager.h"
#include "core/PluginOrder.h"
#include "interfaces/IPlugin.h"
#include "common/Logger.h"
#include <QGroupBox>
#include <QHBoxLayout>
#include <QVBoxLayout>
#include <QFormLayout>
#include <QPushButton>
#include <QLineEdit>
#include <QLabel>
#include <QTabWidget>
#include <QColorDialog>
#include <QFrame>
#include <QDialogButtonBox>
#include <QDir>
#include <QFileDialog>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QMap>
#include <QMessageBox>
#include <QStringList>

namespace rustcam {

namespace {

/// 把客户端图层 JSON 摘成一屏可读文本（维度 + SRS + 瓦片地址）。
QString describeClientLayers()
{
    const QString json =
        SystemConfig::instance()->getValue(CFG_MAP_LAYERS_JSON, "[]").toString();
    QJsonParseError err{};
    const QJsonDocument doc = QJsonDocument::fromJson(json.toUtf8(), &err);
    if (err.error != QJsonParseError::NoError || !doc.isArray()) {
        return QObject::tr("（尚未配置图层）");
    }

    QStringList parts;
    const QJsonArray array = doc.array();
    for (const QJsonValue& value : array) {
        const QJsonObject obj = value.toObject();
        const QString dim = obj.value(QStringLiteral("dim")).toString();
        const QString srs = obj.value(QStringLiteral("srs")).toString();
        const QString url = obj.value(QStringLiteral("url")).toString();
        const int minZoom = obj.value(QStringLiteral("min_zoom")).toInt(0);
        const int maxZoom = obj.value(QStringLiteral("max_zoom")).toInt(19);
        parts.append(QStringLiteral("%1D %2 z%3-%4 %5")
                         .arg(dim == QStringLiteral("3d") ? QStringLiteral("3")
                                                          : QStringLiteral("2"))
                         .arg(srs.isEmpty() ? QStringLiteral("(无 SRS)") : srs)
                         .arg(minZoom)
                         .arg(maxZoom)
                         .arg(url.left(60)));
    }
    return parts.isEmpty() ? QObject::tr("（尚未配置图层）") : parts.join(QStringLiteral("\n"));
}

/// Select the item carrying the given value; keep the current one if there is no match.
void selectByValue(QComboBox* combo, uint16_t value)
{
    const int index = combo->findData(static_cast<uint32_t>(value));
    if (index >= 0) {
        combo->setCurrentIndex(index);
    }
}

} // namespace

SettingsWidget::SettingsWidget(QWidget* parent)
    : QWidget(parent)
    , m_tabWidget(nullptr)
    , m_mediaRateVisibleCheck(nullptr)
    , m_mediaRateAlignCombo(nullptr)
    , m_deviceNameVisibleCheck(nullptr)
    , m_deviceNameAlignCombo(nullptr)
    , m_timeVisibleCheck(nullptr)
    , m_timeAlignCombo(nullptr)
    , m_timeFormatCombo(nullptr)
    , m_watermarkVisibleCheck(nullptr)
    , m_watermarkTextEdit(nullptr)
    , m_osdFontSizeSpin(nullptr)
    , m_osdFontColorBtn(nullptr)
    , m_osdFontColorLabel(nullptr)
    , m_osdBgAlphaSpin(nullptr)
    , m_pluginOrderList(nullptr)
    , m_videoRenderTypeCombo(nullptr)
    , m_videoDecodeTypeCombo(nullptr)
    , m_screenshotPathEdit(nullptr)
    , m_mapLayersView(nullptr)
    , m_wfsUrlEdit(nullptr)
{
    setWindowTitle(tr("Settings"));
    setMinimumWidth(550);
    setMinimumHeight(450);

    QVBoxLayout* mainLayout = new QVBoxLayout(this);

    m_tabWidget = new QTabWidget(this);
    mainLayout->addWidget(m_tabWidget);

    setupOsdDisplayTab();
    setupOsdStyleTab();
    setupScreenshotTab();
    setupVideoEngineTab();
    setupPluginTab();
    setupMapTab();

    loadSettings();

    QPushButton* closeBtn = new QPushButton(tr("Close"), this);
    closeBtn->setFixedWidth(100);
    connect(closeBtn, &QPushButton::clicked, this, &QWidget::close);
    mainLayout->addWidget(closeBtn, 0, Qt::AlignRight);
}

SettingsWidget::~SettingsWidget() {
}

void SettingsWidget::loadSettings() {
    SystemConfig* cfg = SystemConfig::instance();

    m_mediaRateVisibleCheck->setChecked(cfg->getValue(CFG_MEDIA_RATE_VISIBLE, true));
    m_mediaRateAlignCombo->setCurrentIndex(cfg->getValue(CFG_MEDIA_RATE_ALIGN, 3));
    m_deviceNameVisibleCheck->setChecked(cfg->getValue(CFG_DEVICE_NAME_VISIBLE, true));
    m_deviceNameAlignCombo->setCurrentIndex(cfg->getValue(CFG_DEVICE_NAME_ALIGN, 0));
    m_timeVisibleCheck->setChecked(cfg->getValue(CFG_TIME_VISIBLE, true));
    m_timeAlignCombo->setCurrentIndex(cfg->getValue(CFG_TIME_ALIGN, 2));

    QString timeFormat = cfg->getValue(CFG_TIME_FORMAT, "hh:mm:ss").toString();
    int formatIndex = m_timeFormatCombo->findData(timeFormat);
    if (formatIndex >= 0) {
        m_timeFormatCombo->setCurrentIndex(formatIndex);
    }

    m_watermarkVisibleCheck->setChecked(cfg->getValue(CFG_WATERMARK_VISIBLE, false));
    m_watermarkTextEdit->setText(cfg->getValue(CFG_WATERMARK_TEXT, "").toString());
    m_osdFontSizeSpin->setValue(cfg->getValue(CFG_OSD_FONT_SIZE, 14));

    QString colorStr = cfg->getValue(CFG_OSD_FONT_COLOR, "#FFFFFFFF").toString();
    m_osdFontColor = QColor(colorStr);
    m_osdFontColorLabel->setStyleSheet(QString("background-color: %1;").arg(m_osdFontColor.name()));

    m_osdBgAlphaSpin->setValue(cfg->getValue(CFG_OSD_BG_ALPHA, 100));

    selectByValue(m_videoRenderTypeCombo, rustcam::PlayerEngine::renderType());
    selectByValue(m_videoDecodeTypeCombo, rustcam::PlayerEngine::decodeType());

    m_screenshotPathEdit->setText(QDir::toNativeSeparators(SystemConfig::screenshotDirectory()));

    m_mapLayersView->setPlainText(describeClientLayers());
    m_wfsUrlEdit->setText(cfg->getValue(CFG_MAP_WFS_JSON, "{}").toString());

    refreshPluginList();
}

void SettingsWidget::setupOsdDisplayTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* rateGroup = new QGroupBox(tr("Media Rate"), tab);
    QFormLayout* rateLayout = new QFormLayout(rateGroup);

    m_mediaRateVisibleCheck = new QCheckBox(tr("Show media rate"), tab);
    rateLayout->addRow(tr("Display:"), m_mediaRateVisibleCheck);

    m_mediaRateAlignCombo = new QComboBox(tab);
    m_mediaRateAlignCombo->addItem(tr("Top Left"), 0);
    m_mediaRateAlignCombo->addItem(tr("Top Right"), 1);
    m_mediaRateAlignCombo->addItem(tr("Bottom Left"), 2);
    m_mediaRateAlignCombo->addItem(tr("Bottom Right"), 3);
    rateLayout->addRow(tr("Position:"), m_mediaRateAlignCombo);

    layout->addWidget(rateGroup);

    QGroupBox* nameGroup = new QGroupBox(tr("Device Name"), tab);
    QFormLayout* nameLayout = new QFormLayout(nameGroup);

    m_deviceNameVisibleCheck = new QCheckBox(tr("Show device name"), tab);
    nameLayout->addRow(tr("Display:"), m_deviceNameVisibleCheck);

    m_deviceNameAlignCombo = new QComboBox(tab);
    m_deviceNameAlignCombo->addItem(tr("Top Left"), 0);
    m_deviceNameAlignCombo->addItem(tr("Top Right"), 1);
    m_deviceNameAlignCombo->addItem(tr("Bottom Left"), 2);
    m_deviceNameAlignCombo->addItem(tr("Bottom Right"), 3);
    nameLayout->addRow(tr("Position:"), m_deviceNameAlignCombo);

    layout->addWidget(nameGroup);

    QGroupBox* timeGroup = new QGroupBox(tr("Time Display"), tab);
    QFormLayout* timeLayout = new QFormLayout(timeGroup);

    m_timeVisibleCheck = new QCheckBox(tr("Show time"), tab);
    timeLayout->addRow(tr("Display:"), m_timeVisibleCheck);

    m_timeAlignCombo = new QComboBox(tab);
    m_timeAlignCombo->addItem(tr("Top Left"), 0);
    m_timeAlignCombo->addItem(tr("Top Right"), 1);
    m_timeAlignCombo->addItem(tr("Bottom Left"), 2);
    m_timeAlignCombo->addItem(tr("Bottom Right"), 3);
    timeLayout->addRow(tr("Position:"), m_timeAlignCombo);

    m_timeFormatCombo = new QComboBox(tab);
    m_timeFormatCombo->addItem(tr("12:30:45"), "hh:mm:ss");
    m_timeFormatCombo->addItem(tr("12:30"), "hh:mm");
    m_timeFormatCombo->addItem(tr("2024-01-15"), "yyyy-MM-dd");
    m_timeFormatCombo->addItem(tr("2024-01-15 12:30:45"), "yyyy-MM-dd hh:mm:ss");
    m_timeFormatCombo->addItem(tr("01/15 12:30"), "MM/dd hh:mm");
    m_timeFormatCombo->addItem(tr("15 12:30"), "dd hh:mm");
    timeLayout->addRow(tr("Format:"), m_timeFormatCombo);

    layout->addWidget(timeGroup);

    QGroupBox* watermarkGroup = new QGroupBox(tr("Watermark"), tab);
    QFormLayout* watermarkLayout = new QFormLayout(watermarkGroup);

    m_watermarkVisibleCheck = new QCheckBox(tr("Show watermark"), tab);
    watermarkLayout->addRow(tr("Display:"), m_watermarkVisibleCheck);

    m_watermarkTextEdit = new QLineEdit(tab);
    m_watermarkTextEdit->setPlaceholderText(tr("Watermark text"));
    watermarkLayout->addRow(tr("Text:"), m_watermarkTextEdit);

    layout->addWidget(watermarkGroup);
    layout->addStretch();

    connect(m_mediaRateVisibleCheck, &QCheckBox::toggled, this, &SettingsWidget::onMediaRateVisibleChanged);
    connect(m_mediaRateAlignCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onMediaRateAlignChanged);
    connect(m_deviceNameVisibleCheck, &QCheckBox::toggled, this, &SettingsWidget::onDeviceNameVisibleChanged);
    connect(m_deviceNameAlignCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onDeviceNameAlignChanged);
    connect(m_timeVisibleCheck, &QCheckBox::toggled, this, &SettingsWidget::onTimeVisibleChanged);
    connect(m_timeAlignCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onTimeAlignChanged);
    connect(m_timeFormatCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onTimeFormatChanged);
    connect(m_watermarkVisibleCheck, &QCheckBox::toggled, this, &SettingsWidget::onWatermarkVisibleChanged);
    connect(m_watermarkTextEdit, &QLineEdit::textChanged, this, &SettingsWidget::onWatermarkTextChanged);

    m_tabWidget->addTab(tab, tr("OSD Display"));
}

void SettingsWidget::setupOsdStyleTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* styleGroup = new QGroupBox(tr("OSD Style"), tab);
    QFormLayout* styleLayout = new QFormLayout(styleGroup);

    m_osdFontSizeSpin = new QSpinBox(tab);
    m_osdFontSizeSpin->setMinimum(8);
    m_osdFontSizeSpin->setMaximum(32);
    m_osdFontSizeSpin->setSuffix(tr(" px"));
    styleLayout->addRow(tr("Font Size:"), m_osdFontSizeSpin);

    QHBoxLayout* colorLayout = new QHBoxLayout();
    m_osdFontColorBtn = new QPushButton(tr("Select Color"), tab);
    m_osdFontColorLabel = new QLabel(tab);
    m_osdFontColorLabel->setFixedSize(60, 24);
    m_osdFontColorLabel->setFrameStyle(QFrame::Box | QFrame::Sunken);
    colorLayout->addWidget(m_osdFontColorBtn);
    colorLayout->addWidget(m_osdFontColorLabel);
    colorLayout->addStretch();
    styleLayout->addRow(tr("Font Color:"), colorLayout);

    m_osdBgAlphaSpin = new QSpinBox(tab);
    m_osdBgAlphaSpin->setMinimum(0);
    m_osdBgAlphaSpin->setMaximum(255);
    styleLayout->addRow(tr("Background Alpha:"), m_osdBgAlphaSpin);

    layout->addWidget(styleGroup);
    layout->addStretch();

    connect(m_osdFontSizeSpin, QOverload<int>::of(&QSpinBox::valueChanged), this, &SettingsWidget::onOsdFontSizeChanged);
    connect(m_osdFontColorBtn, &QPushButton::clicked, this, &SettingsWidget::onOsdFontColorClicked);
    connect(m_osdBgAlphaSpin, QOverload<int>::of(&QSpinBox::valueChanged), this, &SettingsWidget::onOsdBgAlphaChanged);

    m_tabWidget->addTab(tab, tr("OSD Style"));
}

void SettingsWidget::setupScreenshotTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* pathGroup = new QGroupBox(tr("Screenshot Storage"), tab);
    QFormLayout* pathLayout = new QFormLayout(pathGroup);

    QHBoxLayout* pathRow = new QHBoxLayout();
    m_screenshotPathEdit = new QLineEdit(tab);
    m_screenshotPathEdit->setReadOnly(true);
    pathRow->addWidget(m_screenshotPathEdit, 1);

    QPushButton* browseBtn = new QPushButton(tr("Browse..."), tab);
    pathRow->addWidget(browseBtn);
    pathLayout->addRow(tr("Save Path:"), pathRow);

    layout->addWidget(pathGroup);

    QLabel* hintLabel = new QLabel(tr("File name: ChannelName_YYYY_MM_DD_HH_MM_SS_nnn.jpeg"), tab);
    hintLabel->setStyleSheet("color: gray; font-size: 11px;");
    layout->addWidget(hintLabel);

    QLabel* fallbackLabel = new QLabel(tr("If the path is unavailable, screenshots are saved to <working dir>/screenshot."), tab);
    fallbackLabel->setStyleSheet("color: gray; font-size: 11px;");
    fallbackLabel->setWordWrap(true);
    layout->addWidget(fallbackLabel);

    layout->addStretch();

    connect(browseBtn, &QPushButton::clicked, this, [this]() {
        const QString dir = QFileDialog::getExistingDirectory(
            this, tr("Select Screenshot Directory"), m_screenshotPathEdit->text());
        if (dir.isEmpty()) {
            return;
        }
        m_screenshotPathEdit->setText(QDir::toNativeSeparators(dir));
        SystemConfig::instance()->setValue(CFG_SCREENSHOT_PATH, dir);
    });

    m_tabWidget->addTab(tab, tr("Screenshot"));
}

void SettingsWidget::setupVideoEngineTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* engineGroup = new QGroupBox(tr("Render and Decode"), tab);
    QFormLayout* engineLayout = new QFormLayout(engineGroup);

    m_videoRenderTypeCombo = new QComboBox(tab);
    for (const rustcam::PlayerEngine::Option& option : rustcam::PlayerEngine::renderTypeOptions()) {
        m_videoRenderTypeCombo->addItem(option.label, static_cast<uint32_t>(option.value));
    }
    engineLayout->addRow(tr("Render Type:"), m_videoRenderTypeCombo);

    m_videoDecodeTypeCombo = new QComboBox(tab);
    for (const rustcam::PlayerEngine::Option& option : rustcam::PlayerEngine::decodeTypeOptions()) {
        m_videoDecodeTypeCombo->addItem(option.label, static_cast<uint32_t>(option.value));
    }
    engineLayout->addRow(tr("Decode Type:"), m_videoDecodeTypeCombo);

    layout->addWidget(engineGroup);

    QLabel* hintLabel = new QLabel(tr("Hint: render and decode settings take effect after restarting the client."), tab);
    hintLabel->setStyleSheet("color: gray; font-size: 11px;");
    hintLabel->setWordWrap(true);
    layout->addWidget(hintLabel);
    layout->addStretch();

    connect(m_videoRenderTypeCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onVideoRenderTypeChanged);
    connect(m_videoDecodeTypeCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this, &SettingsWidget::onVideoDecodeTypeChanged);

    m_tabWidget->addTab(tab, tr("Video Engine"));
}

void SettingsWidget::setupPluginTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* orderGroup = new QGroupBox(tr("Plugin Order"), tab);
    QVBoxLayout* orderLayout = new QVBoxLayout(orderGroup);

    m_pluginOrderList = new QListWidget(tab);
    m_pluginOrderList->setDragDropMode(QListWidget::InternalMove);
    m_pluginOrderList->setSelectionMode(QListWidget::SingleSelection);
    orderLayout->addWidget(m_pluginOrderList);

    QHBoxLayout* btnLayout = new QHBoxLayout();
    QPushButton* upBtn = new QPushButton(tr("Move Up"), tab);
    QPushButton* downBtn = new QPushButton(tr("Move Down"), tab);
    btnLayout->addWidget(upBtn);
    btnLayout->addWidget(downBtn);
    btnLayout->addStretch();
    orderLayout->addLayout(btnLayout);

    QLabel* hintLabel = new QLabel(tr("Hint: Drag to reorder, order affects left navigation bar"), tab);
    hintLabel->setStyleSheet("color: gray; font-size: 11px;");
    orderLayout->addWidget(hintLabel);

    layout->addWidget(orderGroup);

    connect(m_pluginOrderList->model(), &QAbstractItemModel::rowsMoved, this, &SettingsWidget::onPluginOrderChanged);
    connect(upBtn, &QPushButton::clicked, this, &SettingsWidget::onPluginMoveUp);
    connect(downBtn, &QPushButton::clicked, this, &SettingsWidget::onPluginMoveDown);

    m_tabWidget->addTab(tab, tr("Plugin Management"));
}

void SettingsWidget::setupMapTab() {
    QWidget* tab = new QWidget(this);
    QVBoxLayout* layout = new QVBoxLayout(tab);

    QGroupBox* mapGroup = new QGroupBox(tr("Electronic Map"), tab);
    QFormLayout* mapLayout = new QFormLayout(mapGroup);

    m_mapLayersView = new QPlainTextEdit(tab);
    m_mapLayersView->setReadOnly(true);
    m_mapLayersView->setMinimumHeight(140);
    m_mapLayersView->setPlaceholderText(tr("在 Web 端「电子地图」设置里配置客户端图层"));
    mapLayout->addRow(tr("Client Layers:"), m_mapLayersView);

    m_wfsUrlEdit = new QLineEdit(tab);
    m_wfsUrlEdit->setReadOnly(true);
    m_wfsUrlEdit->setPlaceholderText(tr("http://localhost:8080/geoserver/ows?service=WFS&version=2.0.0&request=GetFeature"));
    mapLayout->addRow(tr("WFS (url + srsName):"), m_wfsUrlEdit);

    layout->addWidget(mapGroup);

    QLabel* hintLabel = new QLabel(tr("Hint: The map addresses are served by the server and loaded on startup, they cannot be changed here."), tab);
    hintLabel->setStyleSheet("color: gray; font-size: 11px;");
    hintLabel->setWordWrap(true);
    layout->addWidget(hintLabel);

    layout->addStretch();

    m_tabWidget->addTab(tab, tr("Electronic Map"));
}

void SettingsWidget::refreshPluginList() {
    m_pluginOrderList->clear();

    PluginManager* pm = PluginManager::instance();
    QMap<QString, QString> displayNames;
    QStringList availableIds;
    for (IPlugin* plugin : pm->allPlugins()) {
        availableIds.append(plugin->id());
        displayNames.insert(plugin->id(), plugin->displayName());
    }

    if (availableIds.isEmpty()) {
        // 插件还没加载出来时，至少给出内置插件，避免列表是空的。
        availableIds = defaultPluginIds();
        displayNames = {
            {"live_video", tr("Live Video")},
            {"alarm", tr("Alarm Center")},
            {"playback", tr("Playback")},
            {"map", tr("Map")},
            {"settings", tr("Settings")}
        };
    }

    QStringList configured = SystemConfig::instance()->getValue(CFG_PLUGIN_ORDER).toStringList();
    if (configured.isEmpty()) {
        configured = defaultPluginIds();
    }

    for (const QString& id : orderPluginIds(configured, availableIds)) {
        QString displayName = displayNames.value(id, id);
        QListWidgetItem* item = new QListWidgetItem(displayName, m_pluginOrderList);
        item->setData(Qt::UserRole, id);
    }
}

void SettingsWidget::onPluginOrderChanged() {
    QStringList order;
    for (int i = 0; i < m_pluginOrderList->count(); ++i) {
        QListWidgetItem* item = m_pluginOrderList->item(i);
        order.append(item->data(Qt::UserRole).toString());
    }

    SystemConfig::instance()->setValue(CFG_PLUGIN_ORDER, order);
}

void SettingsWidget::onPluginMoveUp() {
    int row = m_pluginOrderList->currentRow();
    if (row > 0) {
        QListWidgetItem* item = m_pluginOrderList->takeItem(row);
        m_pluginOrderList->insertItem(row - 1, item);
        m_pluginOrderList->setCurrentItem(item);
        onPluginOrderChanged();
    }
}

void SettingsWidget::onPluginMoveDown() {
    int row = m_pluginOrderList->currentRow();
    if (row < m_pluginOrderList->count() - 1) {
        QListWidgetItem* item = m_pluginOrderList->takeItem(row);
        m_pluginOrderList->insertItem(row + 1, item);
        m_pluginOrderList->setCurrentItem(item);
        onPluginOrderChanged();
    }
}

void SettingsWidget::onMediaRateVisibleChanged(bool checked) {
    SystemConfig::instance()->setValue(CFG_MEDIA_RATE_VISIBLE, checked);
}

void SettingsWidget::onMediaRateAlignChanged(int index) {
    SystemConfig::instance()->setValue(CFG_MEDIA_RATE_ALIGN, index);
}

void SettingsWidget::onDeviceNameVisibleChanged(bool checked) {
    SystemConfig::instance()->setValue(CFG_DEVICE_NAME_VISIBLE, checked);
}

void SettingsWidget::onDeviceNameAlignChanged(int index) {
    SystemConfig::instance()->setValue(CFG_DEVICE_NAME_ALIGN, index);
}

void SettingsWidget::onTimeVisibleChanged(bool checked) {
    SystemConfig::instance()->setValue(CFG_TIME_VISIBLE, checked);
}

void SettingsWidget::onTimeAlignChanged(int index) {
    SystemConfig::instance()->setValue(CFG_TIME_ALIGN, index);
}

void SettingsWidget::onTimeFormatChanged(int index) {
    QString format = m_timeFormatCombo->itemData(index).toString();
    SystemConfig::instance()->setValue(CFG_TIME_FORMAT, format);
}

void SettingsWidget::onWatermarkVisibleChanged(bool checked) {
    SystemConfig::instance()->setValue(CFG_WATERMARK_VISIBLE, checked);
}

void SettingsWidget::onWatermarkTextChanged(const QString& text) {
    SystemConfig::instance()->setValue(CFG_WATERMARK_TEXT, text);
}

void SettingsWidget::onOsdFontSizeChanged(int value) {
    SystemConfig::instance()->setValue(CFG_OSD_FONT_SIZE, value);
}

void SettingsWidget::onOsdFontColorClicked() {
    QColor color = QColorDialog::getColor(m_osdFontColor, this, tr("Select font color"));
    if (color.isValid()) {
        m_osdFontColor = color;
        m_osdFontColorLabel->setStyleSheet(QString("background-color: %1;").arg(color.name()));
        SystemConfig::instance()->setValue(CFG_OSD_FONT_COLOR, color.name(QColor::HexArgb));
    }
}

void SettingsWidget::onOsdBgAlphaChanged(int value) {
    SystemConfig::instance()->setValue(CFG_OSD_BG_ALPHA, value);
}

void SettingsWidget::onVideoRenderTypeChanged(int index) {
    Q_UNUSED(index);

    const uint16_t value = static_cast<uint16_t>(m_videoRenderTypeCombo->currentData().toUInt());
    if (value == rustcam::PlayerEngine::renderType()) {
        return;
    }

    rustcam::PlayerEngine::setRenderType(value);
    promptRestart();
}

void SettingsWidget::onVideoDecodeTypeChanged(int index) {
    Q_UNUSED(index);

    const uint16_t value = static_cast<uint16_t>(m_videoDecodeTypeCombo->currentData().toUInt());
    if (value == rustcam::PlayerEngine::decodeType()) {
        return;
    }

    rustcam::PlayerEngine::setDecodeType(value);
    promptRestart();
}

void SettingsWidget::promptRestart() {
    QMessageBox box(this);
    box.setIcon(QMessageBox::Information);
    box.setWindowTitle(tr("Restart Required"));
    box.setText(tr("Video engine settings saved."));
    box.setInformativeText(tr("Restart the client to apply the new render and decode settings."));

    QPushButton* restartBtn = box.addButton(tr("Restart Now"), QMessageBox::AcceptRole);
    box.addButton(tr("Later"), QMessageBox::RejectRole);
    box.setDefaultButton(restartBtn);
    box.exec();

    if (box.clickedButton() == restartBtn) {
        rustcam::App::instance()->restart();
    }
}

}
