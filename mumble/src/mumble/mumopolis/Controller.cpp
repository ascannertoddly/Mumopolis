// MUMOPOLIS: new file.
#include "Controller.h"

#include "Chats.h"
#include "Panel.h"
#include "SetupDialog.h"

#include "About.h"
#include "AudioWizard.h"
#include "ConfigDialog.h"
#include "MainWindow.h"
#include "ServerHandler.h"
#include "Global.h"

#include <QtCore/QCoreApplication>
#include <QtCore/QCryptographicHash>
#include <QtCore/QDir>
#include <QtCore/QFileInfo>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonDocument>
#include <QtCore/QMutex>
#include <QtCore/QRegularExpression>
#include <QtCore/QSettings>
#include <QtCore/QStandardPaths>
#include <QtCore/QThread>
#include <QtCore/QTimer>
#include <QtGui/QScreen>
#include <QtWidgets/QApplication>
#include <QtWidgets/QListWidget>
#include <QtWidgets/QMenu>
#include <QtWidgets/QMessageBox>
#include <QtWidgets/QPushButton>

#include <cstdlib>

namespace Mumopolis {

namespace {
	// Written on the main thread, read on the connection's thread.
	Controller *running = nullptr;

	QMutex pinLock;
	unsigned short pinnedPort = 0;
	QByteArray pinnedDigest;

	/// What a host should know about friends reaching them (VOI-3, CON-5).
	QString describeNetwork(const QJsonObject &network) {
		const QString router  = network.value(QLatin1String("router")).toString();
		const QString local   = network.value(QLatin1String("local_address")).toString();
		const QString outside = network.value(QLatin1String("public_address")).toString();
		const QString port    = QString::number(network.value(QLatin1String("port")).toInt());

		if (network.value(QLatin1String("friend_reached")).toBool()) {
			return Controller::tr("You are hosting. A friend has connected from outside your home, so it works.");
		}
		if (network.value(QLatin1String("self_test_passed")).toBool()) {
			return Controller::tr("You are hosting. A test through your internet address reached this PC.");
		}
		if (router == QLatin1String("off")) {
			return Controller::tr("You are hosting for your home network only.");
		}
		if (outside.isEmpty()) {
			return Controller::tr("You are hosting, but your internet address could not be found. Check your "
								  "connection, then choose Check again.");
		}
		const QString byHand = local.isEmpty()
								   ? Controller::tr("forward UDP port %1 to this PC in your router").arg(port)
								   : Controller::tr("forward UDP port %1 to %2 in your router").arg(port, local);
		QString text         = Controller::tr("You are hosting. Internet address %1, UDP port %2.").arg(outside, port);
		text += QLatin1Char(' ');
		if (network.value(QLatin1String("second_router")).toBool()) {
			text += Controller::tr("Your router is itself behind another router, or your internet provider shares "
								   "addresses. Friends can often still connect, so invite one to try. If they "
								   "cannot, turn on the Cloudflare tunnel below.");
		} else if (router == QLatin1String("opened")) {
			text += Controller::tr("Your router opened the port.");
		} else if (router == QLatin1String("closed")) {
			text += Controller::tr("The port was not opened automatically: %1. Friends can often still connect, so "
								   "invite one to try. If they cannot, turn on the Cloudflare tunnel below, or "
								   "%2.")
						.arg(network.value(QLatin1String("problem")).toString(), byHand);
		}
		return text;
	}

	QString program(const char *variable, const char *name) {
		const QString chosen = qEnvironmentVariable(variable);
		if (!chosen.isEmpty()) {
			return chosen;
		}
#ifdef Q_OS_WIN
		const QString file = QString::fromLatin1("%1.exe").arg(QLatin1String(name));
#else
		const QString file = QLatin1String(name);
#endif
		return QDir(QCoreApplication::applicationDirPath()).absoluteFilePath(file);
	}

	QString ownDataDirectory() {
		return QStandardPaths::writableLocation(QStandardPaths::AppDataLocation) + QLatin1String("/agent");
	}

	/// Where versions up to 0.1.44 kept it: inside Mumble's data folder.
	QString earlierDataDirectory() {
		return QDir::cleanPath(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation)
							   + QLatin1String("/../../Mumble/Mumble/mumopolis"));
	}

	QString dataDirectory() {
		const QString chosen = qEnvironmentVariable("MUMOPOLIS_DATA");
		if (!chosen.isEmpty()) {
			return chosen;
		}
		// If the earlier folder could not be moved, carry on there: the keys
		// matter more than where they are.
		if (!QFileInfo::exists(ownDataDirectory()) && QFileInfo::exists(earlierDataDirectory())) {
			return earlierDataDirectory();
		}
		return ownDataDirectory();
	}

	/// The voice server only accepts some characters in names.
	QString serverName(const QString &name) {
		static const QRegularExpression refused(QLatin1String("[^ \\-=\\w\\[\\]\\{\\}\\(\\)\\@\\|\\.]"),
												QRegularExpression::UseUnicodePropertiesOption);
		QString allowed = name;
		return allowed.replace(refused, QLatin1String("_"));
	}
} // namespace

void endCheck(int code) {
	Global::get().s.mumbleQuitNormally = true;
	Global::get().s.save();
	std::_Exit(code);
}

void adoptEarlierData() {
	if (!QFileInfo::exists(ownDataDirectory()) && QFileInfo::exists(earlierDataDirectory())) {
		QDir().mkpath(QFileInfo(ownDataDirectory()).path());
		if (!QDir().rename(earlierDataDirectory(), ownDataDirectory())) {
			qWarning("Could not move the Mumopolis data folder; using it where it is");
			return;
		}
	}
	// Our options, in a group of their own inside Mumble's settings.
	QSettings earlier(QLatin1String("Mumble"), QLatin1String("Mumble"));
	earlier.beginGroup(QLatin1String("mumopolis"));
	const QStringList keys = earlier.childKeys();
	if (keys.isEmpty()) {
		return;
	}
	QSettings ours;
	for (const QString &key : keys) {
		const QString name = QLatin1String("mumopolis/") + key;
		if (!ours.contains(name)) {
			ours.setValue(name, earlier.value(key));
		}
	}
	earlier.remove(QString());
}

bool askAboutTray(QWidget *window) {
	QMessageBox box(QMessageBox::Question, QLatin1String("Mumopolis"),
					Controller::tr("Keep Mumopolis running when you close the window?"), QMessageBox::Cancel, window);
	box.setTextFormat(Qt::PlainText);
	box.setInformativeText(Controller::tr("It stays in the tray, so that you keep getting messages and your friends "
										  "can still reach the group while this PC hosts it. You can change this in "
										  "Settings, under User Interface."));
	QPushButton *keep = box.addButton(Controller::tr("Keep running"), QMessageBox::AcceptRole);
	QPushButton *quit = box.addButton(Controller::tr("Quit"), QMessageBox::DestructiveRole);
	box.setDefaultButton(keep);
	box.exec();
	if (box.clickedButton() == keep) {
		Global::get().s.quitBehavior = QuitBehavior::ALWAYS_MINIMIZE;
	} else if (box.clickedButton() == quit) {
		Global::get().s.quitBehavior = QuitBehavior::ALWAYS_QUIT;
	} else {
		return false;
	}
	return true;
}

void addTrayActions(QMenu *menu) {
	if (!running) {
		return;
	}
	QAction *pause = menu->addAction(Controller::tr("Pause hosting"));
	pause->setCheckable(true);
	pause->setChecked(running->neverHost());
	QObject::connect(pause, &QAction::toggled, menu, [](bool on) {
		if (running) {
			running->send(
				{ { QLatin1String("cmd"), QLatin1String("hosting_settings") }, { QLatin1String("never_host"), on } });
		}
	});
	menu->addSeparator();
}

#ifdef Q_OS_WIN
namespace {
	const char RUN_KEY[] = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
} // namespace
#endif

bool startsWithWindows() {
#ifdef Q_OS_WIN
	return QSettings(QLatin1String(RUN_KEY), QSettings::NativeFormat).contains(QLatin1String("Mumopolis"));
#else
	return false;
#endif
}

void setStartWithWindows(bool on) {
#ifdef Q_OS_WIN
	QSettings run(QLatin1String(RUN_KEY), QSettings::NativeFormat);
	if (on) {
		run.setValue(QLatin1String("Mumopolis"),
					 QString::fromLatin1("\"%1\" --hidden")
						 .arg(QDir::toNativeSeparators(QCoreApplication::applicationFilePath())));
	} else {
		run.remove(QLatin1String("Mumopolis"));
	}
#else
	Q_UNUSED(on);
#endif
}

void askToForget() {
	// Nothing should try to start a program that is about to be removed.
	setStartWithWindows(false);
	QDir data(dataDirectory());
	if (!data.exists()) {
		return;
	}
	QMessageBox box(QMessageBox::Question, Controller::tr("Uninstall Mumopolis"),
					Controller::tr("Also delete your Mumopolis keys and groups from this PC?\n\n"
								   "Keep them if you plan to install Mumopolis again. Without them, your friends "
								   "have to invite you again."),
					QMessageBox::Yes | QMessageBox::No);
	box.setDefaultButton(QMessageBox::No);
	// The installer's own window would otherwise cover the question.
	box.setWindowFlag(Qt::WindowStaysOnTopHint);
	if (box.exec() == QMessageBox::Yes) {
		data.removeRecursively();
		QSettings().remove(QLatin1String("mumopolis"));
	}
}

bool chooseAvatar() {
	if (!running) {
		return false;
	}
	running->chats()->chooseAvatar();
	return true;
}

bool removeAvatar() {
	if (!running) {
		return false;
	}
	running->chats()->removeAvatar();
	return true;
}

void voiceDisconnected() {
	if (running) {
		running->showVoice(false);
	}
}

void openInvite(const QString &link) {
	if (running) {
		running->setUp(link);
	}
}

void openEveryDialog(MainWindow *window) {
	// At a person's pace: audio that is stopped the instant it starts can abort.
	const auto shown = [](const char *name) {
		for (int i = 0; i < 20; ++i) {
			QCoreApplication::processEvents();
			QThread::msleep(50);
		}
		qWarning("Mumopolis dialog check: %s opened", name);
	};
	{
		ConfigDialog settings(window);
		settings.show();
		shown("Settings");
		auto *pages = settings.findChild< QListWidget * >(QLatin1String("qlwIcons"));
		for (int i = 0; pages && i < pages->count(); ++i) {
			pages->setCurrentRow(i);
			shown(qUtf8Printable(pages->item(i)->text()));
		}
		settings.accept();
	}
	{
		AudioWizard wizard(window);
		wizard.show();
		shown("Audio wizard");
		wizard.reject();
	}
	AboutDialog about(window);
	about.show();
	shown("About");
}

bool enabled() {
	return QFileInfo::exists(program("MUMOPOLIS_AGENT", "mumo-agent"));
}

bool isAgentAddress(const QString &host, unsigned short port) {
	QMutexLocker lock(&pinLock);
	return pinnedPort != 0 && port == pinnedPort && host == QLatin1String("127.0.0.1");
}

bool certificateMatches(const QByteArray &der) {
	QMutexLocker lock(&pinLock);
	return QCryptographicHash::hash(der, QCryptographicHash::Sha256) == pinnedDigest;
}

Controller::Controller(MainWindow *window) : QObject(window), m_window(window), m_panel(new Panel(this, window)) {
	// UI-1: the chats, then the group beside them, right of the voice rooms.
	m_chats = new Chats(this, window);
	window->addDockWidget(Qt::RightDockWidgetArea, m_panel);
	window->splitDockWidget(window->findChild< QDockWidget * >(QLatin1String("qdwMumopolisChats")), m_panel,
							Qt::Horizontal);
	if (!QSettings().value(QLatin1String("mumopolis/sized"), false).toBool()) {
		QSettings().setValue(QLatin1String("mumopolis/sized"), true);
		// The first time, room for all of it. Once the window is up, or Mumble's
		// own layout would undo it.
		QTimer::singleShot(500, window, [window]() {
			const QRect room = window->screen()->availableGeometry();
			window->resize(qMin(1360, room.width()), qMin(780, room.height() - 40));
		});
	}
	// VOI-4: signing out or shutting down quits, rather than going to the tray.
	connect(qApp, &QGuiApplication::commitDataRequest, window, &MainWindow::on_qaQuit_triggered);
	connect(window, &MainWindow::serverSynchronized, this, [this]() {
		showVoice(true);
		m_chats->voiceJoined();
	});
	connect(&m_agent, &QProcess::readyReadStandardOutput, this, &Controller::readEvents);
	connect(&m_agent, &QProcess::errorOccurred, this, [this](QProcess::ProcessError) {
		if (!m_stopping) {
			m_panel->setStatus(tr("The Mumopolis background program stopped. Restart Mumopolis."));
		}
	});
	connect(&m_agent, qOverload< int, QProcess::ExitStatus >(&QProcess::finished), this, [this]() {
		if (!m_stopping) {
			m_panel->setStatus(tr("The Mumopolis background program stopped. Restart Mumopolis."));
		}
	});
}

Controller::~Controller() {
	running    = nullptr;
	m_stopping = true;
	// The agent leaves when its input closes, after removing its router
	// mapping.
	m_agent.closeWriteChannel();
	if (!m_agent.waitForFinished(6000)) {
		m_agent.kill();
		m_agent.waitForFinished(1000);
	}
}

void Controller::leaveVoice() {
	m_window->on_qaServerDisconnect_triggered();
}

void Controller::showVoice(bool connected) {
	m_panel->setVoice(connected);
}

void Controller::start(const QString &invite) {
	running         = this;
	m_pendingInvite = invite;
	QStringList arguments{ QLatin1String("--data"), dataDirectory(), QLatin1String("--server"),
						   program("MUMOPOLIS_SERVER", "mumble-server") };
	if (QSettings().value(QLatin1String("mumopolis/localOnly"), false).toBool()) {
		arguments << QLatin1String("--local-only");
	}
	m_agent.setProcessChannelMode(QProcess::ForwardedErrorChannel);
	m_agent.start(program("MUMOPOLIS_AGENT", "mumo-agent"), arguments);
}

void Controller::send(const QJsonObject &command) {
	m_agent.write(QJsonDocument(command).toJson(QJsonDocument::Compact) + '\n');
}

void Controller::setUp(const QString &invite) {
	SetupDialog dialog(invite, m_window);
	if (dialog.exec() != QDialog::Accepted) {
		return;
	}
	m_myName = dialog.myName();
	QJsonObject command{ { QLatin1String("my_name"), m_myName } };
	if (dialog.joining()) {
		command.insert(QLatin1String("cmd"), QLatin1String("join"));
		command.insert(QLatin1String("link"), dialog.inviteLink());
	} else {
		command.insert(QLatin1String("cmd"), QLatin1String("create_group"));
		command.insert(QLatin1String("group_name"), dialog.groupName());
	}
	leaveVoice();
	m_panel->clearGroup();
	send(command);
}

void Controller::readEvents() {
	while (m_agent.canReadLine()) {
		const QJsonDocument line = QJsonDocument::fromJson(m_agent.readLine());
		if (line.isObject()) {
			handle(line.object());
		}
	}
}

void Controller::handle(const QJsonObject &event) {
	const QString kind = event.value(QLatin1String("event")).toString();
	if (kind == QLatin1String("ready")) {
		const QJsonArray groups = event.value(QLatin1String("groups")).toArray();
		m_panel->setGroups(groups, QString());
		if (qgetenv("MUMOPOLIS_CHECK_DIALOGS") == "connected") {
			// With an invite, check as a joined member; without, as a host.
			const QString invite = qEnvironmentVariable("MUMOPOLIS_CHECK_INVITE");
			m_myName             = QLatin1String("Check");
			QJsonObject command{ { QLatin1String("my_name"), m_myName } };
			if (invite.isEmpty()) {
				command.insert(QLatin1String("cmd"), QLatin1String("create_group"));
				command.insert(QLatin1String("group_name"), QLatin1String("Check"));
			} else {
				command.insert(QLatin1String("cmd"), QLatin1String("join"));
				command.insert(QLatin1String("link"), invite);
			}
			send(command);
			QTimer::singleShot(20000, this, [this]() { checkDialogsConnected(); });
			return;
		}
		if (!m_pendingInvite.isEmpty() || groups.isEmpty()) {
			const QString invite = m_pendingInvite;
			m_pendingInvite.clear();
			setUp(invite);
			return;
		}
		QString wanted = QSettings().value(QLatin1String("mumopolis/lastGroup")).toString();
		bool known     = false;
		for (const QJsonValue &group : groups) {
			known = known || group.toObject().value(QLatin1String("group")).toString() == wanted;
		}
		if (!known) {
			wanted = groups.first().toObject().value(QLatin1String("group")).toString();
		}
		send({ { QLatin1String("cmd"), QLatin1String("open") }, { QLatin1String("group"), wanted } });
	} else if (kind == QLatin1String("groups")) {
		const QString open = event.value(QLatin1String("open")).toString();
		m_chats->handle(kind, event);
		m_panel->setGroups(event.value(QLatin1String("groups")).toArray(), open);
		if (open.isEmpty()) {
			m_window->on_qaServerDisconnect_triggered();
		}
	} else if (kind == QLatin1String("group")) {
		QSettings().setValue(QLatin1String("mumopolis/lastGroup"), event.value(QLatin1String("group")).toString());
		const QString me = event.value(QLatin1String("me")).toString();
		for (const QJsonValue &member : event.value(QLatin1String("members")).toArray()) {
			if (member.toObject().value(QLatin1String("person")).toString() == me) {
				m_myName = member.toObject().value(QLatin1String("name")).toString();
			}
		}
		m_openGroup = event.value(QLatin1String("group")).toString();
		m_panel->setGroup(event);
		m_chats->handle(kind, event);
	} else if (kind == QLatin1String("voice")) {
		connectVoice(event);
	} else if (kind == QLatin1String("hosting")) {
		m_neverHost = event.value(QLatin1String("never_host")).toBool();
		m_panel->setHosting(event);
	} else if (kind == QLatin1String("invite")) {
		m_panel->showInvite(event.value(QLatin1String("link")).toString());
	} else if (kind == QLatin1String("network")) {
		m_panel->setStatus(describeNetwork(event));
	} else if (kind == QLatin1String("tunnel")) {
		m_panel->setTunnel(event.value(QLatin1String("state")).toString(),
						   event.value(QLatin1String("detail")).toString());
	} else if (kind == QLatin1String("waiting")) {
		m_panel->setStatus(tr("Waiting for an admin to let you in. Tell them this code: %1")
							   .arg(event.value(QLatin1String("code")).toString()));
	} else if (kind == QLatin1String("pending")) {
		m_panel->setPending(event.value(QLatin1String("people")).toArray());
	} else if (kind == QLatin1String("chat")) {
		m_panel->addChat(event);
	} else if (kind == QLatin1String("connecting")) {
		m_panel->setStatus(tr("Looking for the host…"));
	} else if (kind == QLatin1String("offline")) {
		m_panel->setStatus(tr("Offline: %1.").arg(event.value(QLatin1String("reason")).toString()));
	} else if (kind == QLatin1String("removed")) {
		m_window->on_qaServerDisconnect_triggered();
		m_panel->clearGroup();
		m_chats->clear();
		m_panel->setStatus(tr("You are no longer in that group."));
	} else if (kind == QLatin1String("error")) {
		m_panel->showProblem(event.value(QLatin1String("message")).toString());
	} else {
		// Permanent chat.
		m_chats->handle(kind, event);
	}
}

// For CI: as a person would, while hosting and connected: the menu's own path,
// closed with OK, then every page.
void Controller::checkDialogsConnected() {
	if (Global::get().uiSession == 0) {
		qWarning("Mumopolis dialog check: not connected");
		endCheck(3);
	}
	for (int round = 0; round < 2; ++round) {
		QTimer::singleShot(3000, qApp, []() {
			if (auto *dialog = qobject_cast< QDialog * >(QApplication::activeModalWidget())) {
				dialog->accept();
			}
		});
		QMetaObject::invokeMethod(m_window, "openConfigDialog", Qt::DirectConnection);
		qWarning("Mumopolis dialog check: Settings from the menu closed");
	}
	openEveryDialog(m_window);
	endCheck(0);
}

void Controller::connectVoice(const QJsonObject &event) {
	const unsigned short port = static_cast< unsigned short >(event.value(QLatin1String("port")).toInt());
	const QString address     = event.value(QLatin1String("address")).toString();
	m_voiceGroup              = m_openGroup;
	// Choosing the group already being talked in changes nothing.
	if (Global::get().uiSession != 0 && Global::get().sh) {
		QString host, user, password;
		unsigned short current = 0;
		Global::get().sh->getConnectionInfo(host, current, user, password);
		if (host == address && current == port) {
			m_panel->setConnected();
			m_panel->setVoice(true);
			return;
		}
	}
	{
		QMutexLocker lock(&pinLock);
		pinnedPort   = port;
		pinnedDigest = QByteArray::fromHex(event.value(QLatin1String("server_certificate")).toString().toLatin1());
	}
	m_panel->setConnected();
	m_window->connectMumopolis(address, port, serverName(m_myName), event.value(QLatin1String("password")).toString());
}

} // namespace Mumopolis
