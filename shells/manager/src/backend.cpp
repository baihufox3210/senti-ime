#include "backend.h"

#include <QGuiApplication>
#include <QStyleHints>
#include <QVariantMap>

namespace {

void collect(void *user, const char *zhuyin, const char *text, uint32_t count, int manual) {
    auto *out = static_cast<QVariantList *>(user);
    out->append(QVariantMap{
        {"zhuyin", QString::fromUtf8(zhuyin)},
        {"text", QString::fromUtf8(text)},
        {"count", static_cast<int>(count)},
        {"manual", manual != 0},
    });
}

}

Backend::Backend(const char *endpoint, QObject *parent)
    : QObject(parent), client_(ime_client_new(endpoint)) {}

Backend::~Backend() {
    ime_client_free(client_);
}

void Backend::applyColorScheme(const QString &mode) {
    const auto scheme = mode == QLatin1String("dark")    ? Qt::ColorScheme::Dark
                        : mode == QLatin1String("light") ? Qt::ColorScheme::Light
                                                         : Qt::ColorScheme::Unknown;
    QGuiApplication::styleHints()->setColorScheme(scheme);
}

void Backend::refresh() {
    QVariantList list;
    uint32_t total = 0;
    const bool ok = ime_admin_list(client_, collect, &list, &total) != 0;
    connected_ = ok;
    words_ = ok ? list : QVariantList{};
    total_ = ok ? static_cast<int>(total) : 0;
    emit wordsChanged();
    if (!ok) emit failed(QString::fromUtf8(ime_admin_error(client_)));
}

bool Backend::finish(int ok, bool reload) {
    if (!ok) {
        emit failed(QString::fromUtf8(ime_admin_error(client_)));
        return false;
    }
    if (reload) refresh();
    return true;
}

bool Backend::addWord(const QString &zhuyin, const QString &text) {
    return finish(ime_admin_add(client_, zhuyin.toUtf8().constData(), text.toUtf8().constData()), true);
}

bool Backend::forgetWord(const QString &text) {
    return finish(ime_admin_forget(client_, text.toUtf8().constData()), true);
}

bool Backend::forgetLearned() {
    return finish(ime_admin_forget_learned(client_), true);
}

bool Backend::clearHistory() {
    return finish(ime_admin_clear_history(client_), true);
}
