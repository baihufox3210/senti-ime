#pragma once

#include <QObject>
#include <QString>
#include <QVariantList>

extern "C" {
#include "ime_client.h"
}

class Backend : public QObject {
    Q_OBJECT
    Q_PROPERTY(QVariantList words READ words NOTIFY wordsChanged)
    Q_PROPERTY(int total READ total NOTIFY wordsChanged)
    Q_PROPERTY(bool connected READ connected NOTIFY wordsChanged)

public:
    explicit Backend(const char *endpoint = nullptr, QObject *parent = nullptr);
    ~Backend() override;

    QVariantList words() const { return words_; }
    int total() const { return total_; }
    bool connected() const { return connected_; }

    Q_INVOKABLE void refresh();
    Q_INVOKABLE void applyColorScheme(const QString &mode);
    Q_INVOKABLE bool addWord(const QString &zhuyin, const QString &text);
    Q_INVOKABLE bool forgetWord(const QString &text);
    Q_INVOKABLE bool forgetLearned();
    Q_INVOKABLE bool clearHistory();

signals:
    void wordsChanged();
    void failed(const QString &message);

private:
    bool finish(int ok, bool reload);

    ImeClient *client_ = nullptr;
    QVariantList words_;
    int total_ = 0;
    bool connected_ = false;
};
