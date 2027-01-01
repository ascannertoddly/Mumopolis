// MUMOPOLIS: new file. Runs the Mumopolis agent beside the client and acts on
// what it says (docs/specs/01-architecture.md, ARC-1 and ARC-5).
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_CONTROLLER_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_CONTROLLER_H_

#include <QtCore/QByteArray>
#include <QtCore/QJsonObject>
#include <QtCore/QObject>
#include <QtCore/QProcess>
#include <QtCore/QString>

class MainWindow;
class QMenu;
class QWidget;

namespace Mumopolis {

class Chats;
class Panel;

/// Whether the agent program is installed beside the client. Without it the
/// client behaves as Mumble does.
bool enabled();

/// Whether a connection to this address is the one the agent gave us, whose
/// server certificate is known in advance (ARC-4).
bool isAgentAddress(const QString &host, unsigned short port);

/// Whether the certificate is the one the agent named. Safe to call from the
/// connection's thread.
bool certificateMatches(const QByteArray &der);

/// Offer to join with an invite link clicked while the app is running (INV-1).
/// The link holds a secret, so it must not be logged.
void openInvite(const QString &link);

/// CHT-12: Mumble's own "change avatar" goes through the agent, so that the
/// picture is the same in chat and voice. False if Mumopolis is not running.
bool chooseAvatar();
bool removeAvatar();

/// The client has left the voice server, for whatever reason.
void voiceDisconnected();

/// VOI-4: the question asked the first time the window is closed. False if the
/// person cancelled; otherwise their choice is kept as Mumble's quit setting.
bool askAboutTray(QWidget *window);

/// VOI-4: our entries in the tray menu.
void addTrayActions(QMenu *menu);

/// VOI-4: "Start with Windows". Nothing to offer elsewhere.
bool startsWithWindows();
void setStartWithWindows(bool on);

/// INS-9: versions up to 0.1.44 kept their keys, groups and options inside
/// Mumble's folder and registry key. Move them to our own, once.
void adoptEarlierData();

/// INS-4: for the uninstaller. Ask whether to delete this user's keys and
/// groups, and do so only on a yes.
void askToForget();

/// For CI: open the Settings, audio wizard and About windows, and go through
/// every Settings page. A crash is the failure.
void openEveryDialog(MainWindow *window);

/// Leave at once after that check, recorded as a normal quit so that the next
/// start does not stop to ask about broken settings.
[[noreturn]] void endCheck(int code);

class Controller : public QObject {
	Q_OBJECT
	Q_DISABLE_COPY(Controller)

public:
	explicit Controller(MainWindow *window);
	~Controller() override;

	/// Start the agent. `invite` is a link the program was opened with.
	void start(const QString &invite);

	void send(const QJsonObject &command);
	/// Show the dialog to create or join a group.
	void setUp(const QString &invite);
	/// Stop talking. The group itself carries on, and a hosted one keeps
	/// running for the others.
	void leaveVoice();
	void showVoice(bool connected);
	/// The group whose voice the client is connected to, or was last.
	const QString &voiceGroup() const { return m_voiceGroup; }
	/// HST-3, as the agent last said.
	bool neverHost() const { return m_neverHost; }
	Chats *chats() const { return m_chats; }

private:
	void readEvents();
	void handle(const QJsonObject &event);
	void connectVoice(const QJsonObject &event);
	void checkDialogsConnected();

	MainWindow *m_window;
	Panel *m_panel;
	Chats *m_chats;
	QProcess m_agent;
	/// The name this person has in the open group.
	QString m_myName;
	/// The group in view, and the one the last voice connection was for.
	QString m_openGroup;
	QString m_voiceGroup;
	QString m_pendingInvite;
	bool m_stopping  = false;
	bool m_neverHost = false;
};

} // namespace Mumopolis

#endif
