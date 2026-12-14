#include <QApplication>
#include <QDir>
#include <QTextCodec>
#include <QStyleFactory>
#include <QTranslator>
#include <csignal>

#include <curl/curl.h>

#include "App.h"
#include "Logger.h"
#include "PlayerEngineConfig.h"
#include "ThemeStyle.h"
#include "bridge_player/include/core/app_logger.h"
#include "bridge_player/include/core/global_context.h"
#include <QtGui/qopengl.h>
#if defined(Q_OS_WIN)
    #include <windows.h>
    #include <io.h>
    #include <fcntl.h>
#endif

using rustcam::App;

namespace {

// The values used by the settings UI must match the SDK enums; pin them down at compile time.
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::RenderTypeD3D) ==
                  static_cast<uint16_t>(BridgePlayer::VideoRenderType::D3D),
              "render type D3D must match BridgePlayer::VideoRenderType::D3D");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::RenderTypeVulkan) ==
                  static_cast<uint16_t>(BridgePlayer::VideoRenderType::VULKAN),
              "render type VULKAN must match BridgePlayer::VideoRenderType::VULKAN");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::RenderTypeEgl) ==
                  static_cast<uint16_t>(BridgePlayer::VideoRenderType::EGL),
              "render type EGL must match BridgePlayer::VideoRenderType::EGL");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::RenderTypeAuto) ==
                  static_cast<uint16_t>(BridgePlayer::VideoRenderType::AUTO),
              "render type AUTO must match BridgePlayer::VideoRenderType::AUTO");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::DecodeTypeSoftware) ==
                  static_cast<uint16_t>(BridgePlayer::VideoDecodeType::SOFTWARE),
              "decode type SOFTWARE must match BridgePlayer::VideoDecodeType::SOFTWARE");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::DecodeTypeHardware) ==
                  static_cast<uint16_t>(BridgePlayer::VideoDecodeType::HARDWARE),
              "decode type HARDWARE must match BridgePlayer::VideoDecodeType::HARDWARE");
static_assert(static_cast<uint16_t>(rustcam::PlayerEngine::DecodeTypeAuto) ==
                  static_cast<uint16_t>(BridgePlayer::VideoDecodeType::AUTO),
              "decode type AUTO must match BridgePlayer::VideoDecodeType::AUTO");

} // namespace

void setupSignalHandlers()
{
#if defined(Q_OS_WIN)
    SetConsoleCtrlHandler([](DWORD) -> BOOL {
        App::instance()->quit();
        return TRUE;
    }, TRUE);
#else
    signal(SIGINT, [](int) {
        App::instance()->quit();
    });
    signal(SIGTERM, [](int) {
        App::instance()->quit();
    });
#endif
}
#if defined(Q_OS_WIN)
static void forceConsole() {

    if (GetConsoleWindow() != nullptr) {
        return;
    }

    if (AllocConsole()) {

        FILE* f = nullptr;
        freopen_s(&f, "CONOUT$", "w", stdout);
        freopen_s(&f, "CONOUT$", "w", stderr);
        freopen_s(&f, "CONIN$", "r", stdin);

        std::ios::sync_with_stdio(true);

        setvbuf(stdout, nullptr, _IONBF, 0);
        setvbuf(stderr, nullptr, _IONBF, 0);
        std::cout.setf(std::ios::unitbuf);
        std::cerr.setf(std::ios::unitbuf);

        std::cout << "Console allocated." << std::endl;
    }
}
#endif
int main(int argc, char* argv[])
{
    // CEF 已拆分为独立进程 rustcam-browser（见 clientapp/browser/）。
    // 本进程不再加载 libcef.dll，也不做 CEF 子进程分发。


#ifdef QT_OPENGL_ES_2
    printf("QT_OPENGL_ES_2 defined\n");
#else
    printf("QT_OPENGL_ES_2 NOT defined (desktop GL)\n");
#endif
#ifdef QT_OPENGL_ES_3
    printf("QT_OPENGL_ES_3 defined → Qt includes <GLES3/gl3.h>\n");
#else
    printf("QT_OPENGL_ES_3 NOT defined → Qt only includes <GLES2/gl2.h>\n");
#endif
#ifdef GL_R8
    printf("GL_R8 visible\n");
#else
    printf("GL_R8 NOT visible\n");
#endif

#if defined(Q_OS_WIN)
    forceConsole();
#endif
    QTextCodec::setCodecForLocale(QTextCodec::codecForName("UTF-8"));

    QApplication app(argc, argv);
    app.setApplicationName("rustcam-client");
    app.setOrganizationName("rustcam");
    app.setApplicationVersion("1.0.0");
    app.setStyle(new rustcam::ThemeStyle());
    QString appDir = QCoreApplication::applicationDirPath();
    if (!QDir::setCurrent(appDir)) {
        qWarning() << "Failed to set working directory:" << appDir;
    }

    QTranslator translator;
    QStringList translationPaths = {
        appDir + "/translations/zh_CN.qm",
        appDir + "/../translations/zh_CN.qm",
        ":/translations/zh_CN.qm"
    };
    for (const QString& path : translationPaths) {
        if (translator.load(path)) {
            app.installTranslator(&translator);
            break;
        }
    }

    app.setAttribute(Qt::AA_UseHighDpiPixmaps);
    app.setAttribute(Qt::AA_EnableHighDpiScaling);

#if QT_VERSION >= QT_VERSION_CHECK(6, 0, 0)
    app.setHighDpiScaleFactorRoundingPolicy(Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);
#endif
    std::string log_path = "./logs";
    BridgePlayer::Logger::instance().init(log_path, BridgePlayer::LogLevel::TRACE,
                                        BridgePlayer::Logger::Mode::ASYNC, true);
    APP_LOG_STREAM(BridgePlayer::LogLevel::DEBUG) << "init bridge player logger!";
    curl_global_init(CURL_GLOBAL_DEFAULT);
    BridgePlayer::GlobalContextConfig::Ptr config = std::make_shared<BridgePlayer::GlobalContextConfig>();;
    config->video_render_type = rustcam::PlayerEngine::renderType();
    config->video_decode_type = rustcam::PlayerEngine::decodeType();
    BridgePlayer::GlobalContext::instance().install(config);
    APP_LOG_STREAM(BridgePlayer::LogLevel::INFO) << "player engine render type: "
                                                 << config->video_render_type
                                                 << ", decode type: " << config->video_decode_type;

    app.installEventFilter(App::instance());

    setupSignalHandlers();

    if (!App::instance()->initialize()) {
        qCritical() << "Failed to initialize application";
        return 1;
    }

    App::instance()->run();

    int ret = app.exec();

    App::instance()->quit();

    BridgePlayer::GlobalContext::instance().uninstall();
    curl_global_cleanup();
    BridgePlayer::Logger::instance().shutdown();

    // Start the replacement only after this process wound down, so two clients
    // never hold the same server session at the same time.
    if (App::instance()->restartRequested()) {
        App::instance()->spawnReplacementProcess();
    }

    return ret;
}
