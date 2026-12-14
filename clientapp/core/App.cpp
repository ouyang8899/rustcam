#include "App.h"
#include "Logger.h"
#include "ConfigManager.h"
#include "ConfigKeys.h"
#include "SystemConfig.h"
#include "ServerApi.h"
#include "ThemeManager.h"
#include "PluginManager.h"
#include "MainWindow.h"
#include "LoginWindow.h"
#include "SessionManager.h"
#include "WebSocketClient.h"
#include "Utils.h"
#include "EventBus.h"
#include "interfaces/IPlugin.h"
#include <QApplication>
#include <QCommandLineParser>
#include <QProcess>
#include <QTimer>
#include <QDir>
#include <QDateTime>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStyleFactory>
#include <QTranslator>
#include <QLocale>
#include <StyledWidget.h>
#include <ThemeStyle.h>
#ifdef Q_OS_WIN
#include <Windows.h>
#endif

namespace rustcam {

App::App(QObject* parent)
    : QObject(parent)
{
}

App::~App()
{
    LOG_INFO("App", "Application shutting down");
    Logger::instance()->flush();
}

App* App::instance()
{
    static App inst;
    return &inst;
}

bool App::initialize()
{
    if (m_initialized) {
        return true;
    }

    setupEnvironment();
    setupLogging();

    LOG_INFO("App", QString("rustcam Client v%1 (build %2)")
                        .arg(version()).arg(buildNumber()));
    LOG_INFO("App", QString("Qt v%1").arg(qVersion()));

    if (!parseArguments()) {
        LOG_ERROR("App", "Failed to parse command line arguments");
        return false;
    }

    ConfigManager::instance();

    QTranslator* translator = new QTranslator(this);
    if (translator->load("D:/RustCam-Media/clientapp/translations/zh_CN.qm")) {
        QCoreApplication::installTranslator(translator);
        LOG_INFO("App", QString("Translation loaded successfully"));
    } else {
        LOG_ERROR("App", "Failed to load translation");
    }

    ThemeManager::instance()->setTheme(ThemeManager::Theme::MidnightPro);

    QString pluginDir = QCoreApplication::applicationDirPath() + "/rustcam_plugins";
    PluginManager::instance()->loadPlugins(pluginDir);

    LOG_INFO("App", "Application initialized successfully");
    m_initialized = true;

    emit initialized();

    return true;
}

void App::run()
{
    connect(WebSocketClient::instance(), &WebSocketClient::sessionInvalid,
            this, &App::onSessionInvalid);

    m_loginWindow = new LoginWindow();
    m_loginWindow->setAttribute(Qt::WA_DeleteOnClose);
    connect(m_loginWindow, &LoginWindow::loginSuccess, this, &App::onLoginSuccess);
    m_loginWindow->show();
}

void App::onLoginSuccess(const QJsonObject& userInfo)
{
    Q_UNUSED(userInfo)
    LOG_INFO("App", "User logged in successfully, showing main window");
    m_loginWindow->hide();
    m_loginWindow->deleteLater();
    m_loginWindow = nullptr;

    // The map settings are served by the backend; the map plugin is created
    // later and picks the tile url up from the event bus.
    loadMapSettings();

    showMainWindow();

    EventBus::instance()->publish(TOPIC_SESSION_LOGGED_IN);
    LOG_INFO("App", "Published session/loggedIn event");

    WebSocketClient::instance()->setEnabled(true);
}

void App::onSessionInvalid()
{
    LOG_WARNING("App", "Session invalidated by server, returning to login");

    WebSocketClient::instance()->setEnabled(false);
    SessionManager::instance()->clearSession();
    ServerApi::instance()->clearAuthToken();

    MainWindow::instance()->hide();

    m_loginWindow = new LoginWindow();
    m_loginWindow->setAttribute(Qt::WA_DeleteOnClose);
    connect(m_loginWindow, &LoginWindow::loginSuccess, this, &App::onLoginSuccess);
    m_loginWindow->show();
}

void App::loadMapSettings()
{
    ServerApi::instance()->get("/api/v1/settings/map", [this](bool success, const QJsonObject& resp, const QString& error) {
        QString layersJson = QStringLiteral("[]");
        QString wfsJson = QStringLiteral("{}");

        if (success) {
            const QJsonObject data = resp.value("data").toObject();
            const QJsonArray layers = data.value("client_layers").toArray();
            layersJson = QString::fromUtf8(QJsonDocument(layers).toJson(QJsonDocument::Compact));
            const QJsonObject wfs = data.value("wfs").toObject();
            wfsJson = QString::fromUtf8(QJsonDocument(wfs).toJson(QJsonDocument::Compact));
        } else {
            LOG_WARNING("App", QString("Failed to load map settings: %1").arg(error));
        }

        if (success) {
            SystemConfig::instance()->setValue(CFG_MAP_LAYERS_JSON, layersJson);
            SystemConfig::instance()->setValue(CFG_MAP_WFS_JSON, wfsJson);
        } else {
            // Keep the last known values so that the map still has a basemap.
            layersJson = SystemConfig::instance()->getValue(CFG_MAP_LAYERS_JSON).toString();
            wfsJson = SystemConfig::instance()->getValue(CFG_MAP_WFS_JSON).toString();
        }

        LOG_INFO("App", QString("Map settings loaded, client layers: %1").arg(layersJson));

        EventDataPtr data = EventData::create();
        data->m_payload.insert("client_layers", layersJson);
        data->m_payload.insert("wfs", wfsJson);
        EventBus::instance()->publish(TOPIC_MAP_TILES_URL, data);
    });
}

void App::showMainWindow()
{
    ThemeManager::instance()->setTheme(ThemeManager::instance()->currentTheme() == ThemeManager::Theme::None
        ? ThemeManager::Theme::MidnightPro : ThemeManager::instance()->currentTheme());
    MainWindow::instance()->registerPlugins();
    MainWindow::instance()->show();
}

void App::quit()
{
    emit aboutToQuit();
    qApp->quit();
}

void App::restart()
{
    m_restartRequested = true;
    quit();
}

bool App::restartRequested() const
{
    return m_restartRequested;
}

bool App::spawnReplacementProcess() const
{
    const QString program = QCoreApplication::applicationFilePath();
    if (program.isEmpty()) {
        LOG_ERROR("App", "Cannot restart: application path is empty");
        return false;
    }

    const QStringList args = QCoreApplication::arguments().mid(1);
    if (!QProcess::startDetached(program, args)) {
        LOG_ERROR("App", QString("Failed to spawn replacement process: %1").arg(program));
        return false;
    }

    LOG_INFO("App", QString("Replacement process started: %1").arg(program));
    return true;
}

void App::setApplicationName(const QString& name)
{
    QCoreApplication::setApplicationName(name);
}

void App::setOrganizationName(const QString& name)
{
    QCoreApplication::setOrganizationName(name);
}

void App::setupEnvironment()
{
    Utils::ensureDirExists(Utils::getConfigDir());
    Utils::ensureDirExists(Utils::getLogDir());
    Utils::ensureDirExists(Utils::getCacheDir());

    QString logPath = Utils::getLogDir() + "/rustcam-" +
                      QDateTime::currentDateTime().toString("yyyyMMdd") + ".log";
    Logger::instance()->setLogFile(logPath);
    Logger::instance()->setMinLevel(Logger::Info);
}

void App::setupLogging()
{
    LOG_INFO("App", "Logging system initialized");
}

bool App::parseArguments()
{
    QCommandLineParser parser;
    parser.setApplicationDescription("rustcam Video Surveillance Client");
    parser.addHelpOption();
    parser.addVersionOption();

    QCommandLineOption configOption(
        QStringList() << "c" << "config",
        "Specify config file path.",
        "file"
    );
    parser.addOption(configOption);

    QCommandLineOption themeOption(
        QStringList() << "t" << "theme",
        "Set theme (midnight, arctic, obsidian).",
        "theme"
    );
    parser.addOption(themeOption);

    QCommandLineOption fullscreenOption(
        QStringList() << "f" << "fullscreen",
        "Start in fullscreen mode."
    );
    parser.addOption(fullscreenOption);

    parser.process(*qApp);

    if (parser.isSet(configOption)) {
        QString configFile = parser.value(configOption);
        LOG_INFO("App", QString("Using config file: %1").arg(configFile));
    }

    if (parser.isSet(themeOption)) {
        QString theme = parser.value(themeOption).toLower();
        if (theme == "midnight") {
            ThemeManager::instance()->setTheme(ThemeManager::Theme::MidnightPro);
        } else if (theme == "arctic") {
            ThemeManager::instance()->setTheme(ThemeManager::Theme::ArcticClean);
        } else if (theme == "obsidian") {
            ThemeManager::instance()->setTheme(ThemeManager::Theme::ObsidianNeon);
        }
    }

    return true;
}

bool App::eventFilter(QObject* watched, QEvent* event)
{
    if (event->type() == QEvent::FileOpen) {
        return true;
    }
    return QObject::eventFilter(watched, event);
}

}
