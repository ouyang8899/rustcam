#pragma once

#include <QObject>
#include <QString>
#include <QJsonObject>
#include "CoreExport.h"

class QApplication;
class ThemeStyle;

namespace rustcam {

class LoginWindow;
class MainWindow;

class RUSTCAM_CORE_API App : public QObject {
    Q_OBJECT
public:
    static App* instance();

    bool initialize();
    void run();
    void quit();

    /// Request a restart of the client. Settings that only take effect at process
    /// start (player render/decode) need one; the exiting process starts the new one.
    void restart();

    /// Whether a restart has been requested.
    bool restartRequested() const;

    /// Spawn the replacement process. Called after the old process wound down,
    /// so two clients never hold the same server session at the same time.
    bool spawnReplacementProcess() const;

    QString version() const { return "1.0.0"; }
    QString buildNumber() const { return "1"; }

    void setApplicationName(const QString& name);
    void setOrganizationName(const QString& name);

    bool eventFilter(QObject* watched, QEvent* event) override;

signals:
    void initialized();
    void aboutToQuit();

private slots:
    void onLoginSuccess(const QJsonObject& userInfo);
    void onSessionInvalid();

private:
    explicit App(QObject* parent = nullptr);
    ~App();
    Q_DISABLE_COPY(App)

    bool parseArguments();
    void setupEnvironment();
    void setupLogging();
    void loadPlugins();
    void showMainWindow();
    void loadMapSettings();

    QApplication* m_app = nullptr;
    bool m_initialized = false;
    bool m_restartRequested = false;
    LoginWindow* m_loginWindow = nullptr;
    MainWindow* m_mainWindow = nullptr;
};

}
