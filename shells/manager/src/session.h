#pragma once

#include <QObject>
#include <QSocketNotifier>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>
#include <memory>

extern "C" {
#include "ime_client.h"
}

class ImeSession : public QObject {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QVariantList preedit READ preedit NOTIFY preeditChanged)
    Q_PROPERTY(int preeditCursor READ preeditCursor NOTIFY preeditChanged)
    Q_PROPERTY(QStringList candidates READ candidates NOTIFY candidatesChanged)
    Q_PROPERTY(int candidateSelected READ candidateSelected NOTIFY candidatesChanged)
    Q_PROPERTY(bool connected READ connected NOTIFY connectedChanged)

public:
    explicit ImeSession(QObject *parent = nullptr);
    ~ImeSession() override;

    QVariantList preedit() const { return preedit_; }
    int preeditCursor() const { return preeditCursor_; }
    QStringList candidates() const { return candidates_; }
    int candidateSelected() const { return candidateSelected_; }
    bool connected() const { return connected_; }

    Q_INVOKABLE void focusIn();
    Q_INVOKABLE void focusOut();
    Q_INVOKABLE void reset();
    Q_INVOKABLE bool handleKey(int qtKey, const QString &text, int modifiers);
    Q_INVOKABLE void pickCandidate(int index);
    Q_INVOKABLE void setSurrounding(const QString &text, int cursorChars);

signals:
    void committed(const QString &text);
    void preeditChanged();
    void candidatesChanged();
    void connectedChanged();

private:
    static void onAction(void *user, const ImeAction *action);
    void apply();
    void watch();
    void clearComposition();
    void setConnected(bool value);

    ImeClient *client_ = nullptr;
    std::unique_ptr<QSocketNotifier> notifier_;
    QTimer retry_;
    int watchedFd_ = -1;
    bool focused_ = false;
    bool connected_ = false;

    QVariantList preedit_;
    QVariantList nextPreedit_;
    QString nextPreeditText_;
    int nextCursorBytes_ = 0;
    int preeditCursor_ = 0;
    QStringList candidates_;
    QStringList nextCandidates_;
    int candidateSelected_ = 0;
    int nextSelected_ = 0;
};
