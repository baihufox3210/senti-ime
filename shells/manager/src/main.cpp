#include <QGuiApplication>
#include <QIcon>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>

#include "backend.h"
#include "models.h"

int main(int argc, char *argv[]) {
    if (!qEnvironmentVariableIsSet("QT_WAYLAND_DECORATION")) {
        qputenv("QT_WAYLAND_DECORATION", "adwaita");
    }
    QGuiApplication app(argc, argv);
    app.setOrganizationName("senti-ime");
    app.setApplicationName("senti-ime-manager");
    app.setApplicationDisplayName(QStringLiteral("Senti 注音"));
    app.setWindowIcon(QIcon::fromTheme("senti-ime"));
    QQuickStyle::setStyle("Basic");

    const QByteArray endpoint = qgetenv("SENTI_IME_ENDPOINT");
    Backend backend(endpoint.isEmpty() ? nullptr : endpoint.constData());
    Models models(endpoint.isEmpty() ? nullptr : endpoint.constData());
    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty("backend", &backend);
    engine.rootContext()->setContextProperty("models", &models);
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app,
                     [] { QCoreApplication::exit(1); }, Qt::QueuedConnection);
    engine.loadFromModule("SentiManager", "Main");
    backend.refresh();
    return app.exec();
}
