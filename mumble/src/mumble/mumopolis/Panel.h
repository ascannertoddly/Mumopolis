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
	/// Whether the client is connected to the voice server.
	void setVoice(bool connected);
	void setPending(const QJsonArray &people);
	/// The hosted group's Cloudflare tunnel, as the agent reports it (CON-9).
	void setTunnel(const QString &state, const QString &detail);
	/// This PC's hosting choices and what it has measured, as the agent says.
	void setHosting(const QJsonObject &hosting);
	void addChat(const QJsonObject &message);
	void showInvite(const QString &link);
	void showProblem(const QString &message);

private:
	void memberMenu(const QPoint &where);
	void answer(const char *command);
	void sendChat();
	void removeGroup();
	void connectOrDisconnect();
	QString chosenGroup() const;
	void askToInstallTunnel();
	void sendTunnel(bool on, bool install);
	void hostingOptions();

	Controller *m_controller;
	QComboBox *m_groups;
	QPushButton *m_remove;
	QPushButton *m_connect;
	QLabel *m_status;
	QWidget *m_tunnel;
	QLabel *m_tunnelStatus;
	QPushButton *m_tunnelButton;
	QListWidget *m_members;
	QWidget *m_requests;
	QListWidget *m_pending;
	QPushButton *m_invite;
	QPlainTextEdit *m_chat;
	QLineEdit *m_line;
	QString m_me;
	/// Whose PC is hosting, and their name, while one is reached.
	QString m_hostPerson;
	QString m_hostName;
	QJsonObject m_hostingChoices;
	/// The group whose members are listed.
	QString m_shown;
	bool m_voice = false;
	QString m_tunnelState;
	/// Whether the tunnel button turns the tunnel on.
	bool m_tunnelTurnsOn = true;
	/// Set when the person asked for the tunnel, so that only then are they
	/// asked to install its program.
	bool m_tunnelWanted = false;
	bool m_admin        = false;
	bool m_hosting      = false;
};

} // namespace Mumopolis

#endif
