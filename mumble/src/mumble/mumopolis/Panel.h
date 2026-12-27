// MUMOPOLIS: new file. The group, its members, invites and temporary chat.
// Everything that came from someone else is shown as plain text (SEC-11).
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_PANEL_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_PANEL_H_

#include <QtCore/QJsonArray>
#include <QtCore/QJsonObject>
#include <QtWidgets/QDockWidget>

class QComboBox;
class QLabel;
class QLineEdit;
class QListWidget;
class QPlainTextEdit;
class QPushButton;

namespace Mumopolis {

class Controller;

class Panel : public QDockWidget {
	Q_OBJECT
	Q_DISABLE_COPY(Panel)

public:
	Panel(Controller *controller, QWidget *parent);

	void setGroups(const QJsonArray &groups, const QString &open);
	void setGroup(const QJsonObject &group);
	void clearGroup();
	void setStatus(const QString &text);
	void setConnected();
	void setPending(const QJsonArray &people);
	void addChat(const QJsonObject &message);
	void showInvite(const QString &link);
	void showProblem(const QString &message);

private:
	void memberMenu(const QPoint &where);
	void answer(const char *command);
	void sendChat();
	void removeGroup();

	Controller *m_controller;
	QComboBox *m_groups;
	QPushButton *m_remove;
	QLabel *m_status;
	QListWidget *m_members;
	QWidget *m_requests;
	QListWidget *m_pending;
	QPushButton *m_invite;
	QPlainTextEdit *m_chat;
	QLineEdit *m_line;
	QString m_me;
	bool m_admin   = false;
	bool m_hosting = false;
};

} // namespace Mumopolis

#endif
