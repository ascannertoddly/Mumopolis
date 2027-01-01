// MUMOPOLIS: new file.
#include "Panel.h"

#include "Controller.h"

#include "Channel.h"
#include "ClientUser.h"
#include "widgets/TrayIcon.h"
#include "Global.h"

#include <QtCore/QDateTime>
#include <QtCore/QTimer>
#include <QtGui/QClipboard>
#include <QtGui/QGuiApplication>
#include <QtWidgets/QCheckBox>
#include <QtWidgets/QComboBox>
#include <QtWidgets/QDialog>
#include <QtWidgets/QDialogButtonBox>
#include <QtWidgets/QDoubleSpinBox>
#include <QtWidgets/QFormLayout>
#include <QtWidgets/QLabel>
#include <QtWidgets/QLineEdit>
#include <QtWidgets/QListWidget>
#include <QtWidgets/QMenu>
#include <QtWidgets/QMessageBox>
#include <QtWidgets/QPlainTextEdit>
#include <QtWidgets/QPushButton>
#include <QtWidgets/QScrollArea>
#include <QtWidgets/QStyle>
#include <QtWidgets/QVBoxLayout>

namespace Mumopolis {

namespace {
	constexpr int HostingRole = Qt::UserRole + 1;

	unsigned int myChannel() {
		const ClientUser *self = ClientUser::get(Global::get().uiSession);
		return self && self->cChannel ? self->cChannel->iId : 0;
	}

	QString field(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toString();
	}

	bool ask(QWidget *parent, const QString &question) {
		QMessageBox box(QMessageBox::Question, QLatin1String("Mumopolis"), question,
						QMessageBox::Yes | QMessageBox::Cancel, parent);
		box.setTextFormat(Qt::PlainText);
		return box.exec() == QMessageBox::Yes;
	}
} // namespace

Panel::Panel(Controller *controller, QWidget *parent)
	: QDockWidget(tr("Mumopolis"), parent), m_controller(controller), m_groups(new QComboBox),
	  m_remove(new QPushButton(tr("Remove group"))), m_connect(new QPushButton(tr("Connect"))), m_status(new QLabel),
	  m_tunnel(new QWidget), m_tunnelStatus(new QLabel), m_tunnelButton(new QPushButton), m_members(new QListWidget),
	  m_requests(new QWidget), m_pending(new QListWidget), m_invite(new QPushButton(tr("Invite a friend"))),
	  m_chat(new QPlainTextEdit), m_line(new QLineEdit) {
	setObjectName(QLatin1String("qdwMumopolis"));
	setFeatures(QDockWidget::DockWidgetMovable);

	auto *body   = new QWidget;
	auto *layout = new QVBoxLayout(body);

	auto *top = new QHBoxLayout;
	auto *add = new QPushButton(tr("Add group"));
	top->addWidget(m_groups, 1);
	top->addWidget(add);
	layout->addLayout(top);
	m_connect->setEnabled(false);
	layout->addWidget(m_connect);

	m_status->setWordWrap(true);
	m_status->setTextFormat(Qt::PlainText);
	m_status->setTextInteractionFlags(Qt::TextSelectableByMouse);
	layout->addWidget(m_status);

	auto *actions = new QHBoxLayout;
	auto *again   = new QPushButton(tr("Check again"));
	again->setToolTip(tr("Look for the host again, or check your router again"));
	m_remove->setEnabled(false);
	actions->addWidget(again);
	actions->addWidget(m_remove);
	layout->addLayout(actions);
	// Up here, so that a small window does not hide it.
	m_invite->setEnabled(false);
	layout->addWidget(m_invite);
	auto *options = new QPushButton(tr("Hosting options…"));
	layout->addWidget(options);

	auto *tunnel = new QVBoxLayout(m_tunnel);
	tunnel->setContentsMargins(0, 0, 0, 0);
	m_tunnelStatus->setWordWrap(true);
	m_tunnelStatus->setTextFormat(Qt::PlainText);
	tunnel->addWidget(m_tunnelStatus);
	tunnel->addWidget(m_tunnelButton);
	m_tunnel->hide();
	layout->addWidget(m_tunnel);

	auto *requests = new QVBoxLayout(m_requests);
	requests->setContentsMargins(0, 0, 0, 0);
	requests->addWidget(new QLabel(tr("Waiting to join. Check their code with them first.")));
	m_pending->setMaximumHeight(80);
	requests->addWidget(m_pending);
	auto *buttons = new QHBoxLayout;
	auto *approve = new QPushButton(tr("Let in"));
	auto *refuse  = new QPushButton(tr("Refuse"));
	buttons->addWidget(approve);
	buttons->addWidget(refuse);
	requests->addLayout(buttons);
	m_requests->hide();
	layout->addWidget(m_requests);

	layout->addWidget(new QLabel(tr("Members")));
	m_members->setContextMenuPolicy(Qt::CustomContextMenu);
	layout->addWidget(m_members, 1);

	layout->addWidget(new QLabel(tr("Chat in your channel (not saved)")));
	m_chat->setReadOnly(true);
	m_chat->setMaximumBlockCount(1000);
	layout->addWidget(m_chat, 2);
	m_line->setMaxLength(2000);
	m_line->setPlaceholderText(tr("Type a message and press Enter"));
	m_line->setEnabled(false);
	layout->addWidget(m_line);
	// The texts above wrap to several lines. A small window scrolls rather than
	// squashing them.
	auto *scroll = new QScrollArea;
	scroll->setFrameShape(QFrame::NoFrame);
	scroll->setWidgetResizable(true);
	scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
	scroll->setWidget(body);
	scroll->setMinimumWidth(body->minimumSizeHint().width() + style()->pixelMetric(QStyle::PM_ScrollBarExtent));
	setWidget(scroll);

	connect(again, &QPushButton::clicked, this,
			[this]() { m_controller->send({ { QLatin1String("cmd"), QLatin1String("retry") } }); });
	connect(m_connect, &QPushButton::clicked, this, &Panel::connectOrDisconnect);
	connect(m_remove, &QPushButton::clicked, this, &Panel::removeGroup);
	connect(m_tunnelButton, &QPushButton::clicked, this, [this]() {
		m_tunnelWanted = m_tunnelTurnsOn;
		sendTunnel(m_tunnelTurnsOn, false);
	});
	connect(add, &QPushButton::clicked, this, [this]() { m_controller->setUp(QString()); });
	connect(m_groups, &QComboBox::activated, this, [this]() {
		// Another group: stop talking in the last one. Its server, if this PC
		// hosts it, runs on.
		if (chosenGroup() != m_controller->voiceGroup()) {
			m_controller->leaveVoice();
		}
		if (chosenGroup() != m_shown) {
			clearGroup();
		}
		m_remove->setEnabled(true);
		m_connect->setEnabled(true);
		m_controller->send(
			{ { QLatin1String("cmd"), QLatin1String("open") }, { QLatin1String("group"), chosenGroup() } });
	});
	connect(approve, &QPushButton::clicked, this, [this]() { answer("approve"); });
	connect(refuse, &QPushButton::clicked, this, [this]() { answer("refuse"); });
	connect(m_invite, &QPushButton::clicked, this,
			[this]() { m_controller->send({ { QLatin1String("cmd"), QLatin1String("invite") } }); });
	connect(options, &QPushButton::clicked, this, &Panel::hostingOptions);
	connect(m_members, &QListWidget::customContextMenuRequested, this, &Panel::memberMenu);
	connect(m_line, &QLineEdit::returnPressed, this, &Panel::sendChat);
}

QString Panel::chosenGroup() const {
	return m_groups->currentData().toString();
}

void Panel::connectOrDisconnect() {
	if (m_voice) {
		m_controller->leaveVoice();
		setStatus(m_hosting ? tr("You left voice. Your group keeps running for your friends. Choose Connect to "
								 "come back.")
							: tr("You left voice. Choose Connect to come back."));
	} else {
		m_controller->send(
			{ { QLatin1String("cmd"), QLatin1String("open") }, { QLatin1String("group"), chosenGroup() } });
	}
}

void Panel::setVoice(bool connected) {
	m_voice = connected;
	m_connect->setText(connected ? tr("Disconnect") : tr("Connect"));
}

void Panel::setGroups(const QJsonArray &groups, const QString &open) {
	bool waiting = false;
	m_groups->clear();
	for (const QJsonValue &value : groups) {
		const QJsonObject group = value.toObject();
		QString label           = field(group, "name").isEmpty() ? tr("Waiting to join") : field(group, "name");
		const int asking        = group.value(QLatin1String("waiting")).toInt();
		if (asking > 0) {
			label += tr(" (%1 waiting)").arg(asking);
			waiting = true;
		}
		m_groups->addItem(label, field(group, "group"));
		m_groups->setItemData(m_groups->count() - 1, group.value(QLatin1String("hosting")).toBool(), HostingRole);
	}
	const int index = m_groups->findData(open);
	m_groups->setCurrentIndex(index);
	if (index < 0) {
		clearGroup();
	}
	m_remove->setEnabled(index >= 0);
	m_connect->setEnabled(index >= 0);
	m_groups->setPlaceholderText(groups.isEmpty() ? tr("No groups yet") : tr("Choose a group"));
	// Someone is asking to join a group that is out of view.
	if (waiting) {
		show();
		QApplication::alert(window());
	}
}

void Panel::removeGroup() {
	const int index = m_groups->currentIndex();
	if (index < 0) {
		return;
	}
	const bool hosting = m_groups->itemData(index, HostingRole).toBool();
	const QString question =
		hosting ? tr("Remove \"%1\"? This PC hosts it, so your friends lose the group. This cannot be undone.")
				: tr("Remove \"%1\" from this PC? You would need a new invite to come back.");
	const QString group = m_groups->itemData(index).toString();
	if (ask(this, question.arg(m_groups->itemText(index)))) {
		clearGroup();
		setStatus(QString());
		m_controller->send({ { QLatin1String("cmd"), QLatin1String("leave") }, { QLatin1String("group"), group } });
	}
}

void Panel::setGroup(const QJsonObject &group) {
	const QString id = field(group, "group");
	int index        = m_groups->findData(id);
	if (index < 0) {
		m_groups->addItem(field(group, "name"), id);
		index = m_groups->count() - 1;
	}
	m_groups->setItemText(index, field(group, "name"));
	m_groups->setItemData(index, group.value(QLatin1String("hosting")).toBool(), HostingRole);
	m_remove->setEnabled(true);
	m_connect->setEnabled(true);
	m_groups->setCurrentIndex(index);

	m_shown      = id;
	m_me         = field(group, "me");
	m_hosting    = group.value(QLatin1String("hosting")).toBool();
	m_hostPerson = field(group, "host");
	m_hostName.clear();
	m_members->clear();
	for (const QJsonValue &value : group.value(QLatin1String("members")).toArray()) {
		const QJsonObject member = value.toObject();
		const bool creator       = member.value(QLatin1String("creator")).toBool();
		const bool admin         = member.value(QLatin1String("admin")).toBool();
		QString label            = field(member, "name");
		if (creator) {
			label += tr(" (creator)");
		} else if (admin) {
			label += tr(" (admin)");
		}
		if (field(member, "person") == m_hostPerson) {
			m_hostName = label = field(member, "name");
			label += creator ? tr(" (creator, hosting)") : admin ? tr(" (admin, hosting)") : tr(" (hosting)");
		}
		auto *item = new QListWidgetItem(label, m_members);
		item->setData(Qt::UserRole, member);
		if (field(member, "person") == m_me) {
			m_admin = admin;
		}
	}
	// Any admin may invite, whoever hosts.
	m_invite->setEnabled(m_admin && !m_hostPerson.isEmpty());
	m_tunnel->setVisible(m_hosting);
	m_line->setEnabled(true);
}

void Panel::clearGroup() {
	m_shown.clear();
	m_members->clear();
	m_pending->clear();
	m_requests->hide();
	m_tunnel->hide();
	m_tunnelState.clear();
	m_tunnelWanted = false;
	m_hosting      = false;
	m_hostPerson.clear();
	m_hostName.clear();
	m_chat->clear();
	m_invite->setEnabled(false);
	m_line->setEnabled(false);
	m_admin = false;
}

void Panel::setStatus(const QString &text) {
	m_status->setText(text);
}

void Panel::setConnected() {
	if (!m_hosting) {
		setStatus(m_hostName.isEmpty() ? tr("Connected to the host.")
									   : tr("Connected. %1's PC is hosting.").arg(m_hostName));
	}
}

void Panel::setTunnel(const QString &state, const QString &detail) {
	const bool wasInstalling = m_tunnelState == QLatin1String("installing");
	m_tunnelState            = state;
	m_tunnelTurnsOn          = false;
	QString button           = tr("Turn off tunnel");
	QString text;
	if (state == QLatin1String("off")) {
		m_tunnelTurnsOn = true;
		text            = tr("If friends cannot reach you, a free Cloudflare tunnel can carry the connection.");
	} else if (state == QLatin1String("missing")) {
		m_tunnelTurnsOn = true;
		text            = tr("Cloudflare's tunnel program is not installed on this PC.");
	} else if (state == QLatin1String("installing")) {
		button = tr("Installing…");
		text   = tr("Installing Cloudflare's tunnel program. This can take a few minutes.");
	} else if (state == QLatin1String("starting")) {
		text = tr("Starting the Cloudflare tunnel…");
	} else if (state == QLatin1String("on")) {
		text = tr("The Cloudflare tunnel is on. Invites you make now include it.");
		if (detail == QLatin1String("unconfirmed")) {
			text += QLatin1Char(' ') + tr("It may be some minutes before friends can get through it.");
		}
	} else if (wasInstalling) {
		m_tunnelTurnsOn = true;
		text            = tr("The tunnel program was not installed: %1.").arg(detail);
	} else {
		text = tr("The tunnel is not working: %1. Mumopolis keeps trying.").arg(detail);
	}
	if (m_tunnelTurnsOn) {
		button = tr("Turn on Cloudflare tunnel");
	}
	m_tunnelStatus->setText(text);
	m_tunnelButton->setText(button);
	m_tunnelButton->setEnabled(state != QLatin1String("installing"));

	if (state == QLatin1String("missing") && m_tunnelWanted) {
		m_tunnelWanted = false;
		// Outside the reading of the agent's events, which a dialog would stall.
		QTimer::singleShot(0, this, &Panel::askToInstallTunnel);
	}
}

void Panel::askToInstallTunnel() {
	QMessageBox box(QMessageBox::Question, QLatin1String("Mumopolis"), QString(), QMessageBox::Cancel, this);
	box.setTextFormat(Qt::RichText);
#ifndef Q_OS_WIN
	// INS-14: elsewhere the system's own package manager installs it.
	box.setStandardButtons(QMessageBox::Close);
	box.setText(tr("<p>The tunnel needs Cloudflare's tunnel program (cloudflared), which is not installed on this "
				   "PC. Install it with your system's package manager or by following Cloudflare's instructions, "
				   "then turn the tunnel on again.</p>"
				   "<p>Your friends' connections then pass through Cloudflare. It cannot read them, but it sees your "
				   "internet address and theirs.</p>"
				   "<p><a href=\"https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/"
				   "downloads/\">Cloudflare's instructions</a></p>"));
	box.exec();
#else
	box.setText(tr("<p>Mumopolis can install Cloudflare's tunnel program (cloudflared) using Windows' own installer "
				   "(winget). Installing it accepts Cloudflare's license and the installer's terms. Windows may ask "
				   "for your permission.</p>"
				   "<p>Your friends' connections then pass through Cloudflare. It cannot read them, but it sees your "
				   "internet address and theirs.</p>"
				   "<p><a href=\"https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/"
				   "downloads/\">Cloudflare's instructions</a></p>"));
	QPushButton *install = box.addButton(tr("Install it for me"), QMessageBox::AcceptRole);
	box.exec();
	if (box.clickedButton() == install && m_hosting) {
		sendTunnel(true, true);
	}
#endif
}

void Panel::sendTunnel(bool on, bool install) {
	m_controller->send({ { QLatin1String("cmd"), QLatin1String("tunnel") },
						 { QLatin1String("on"), on },
						 { QLatin1String("install"), install } });
}

void Panel::setHosting(const QJsonObject &hosting) {
	m_hostingChoices = hosting;
}

void Panel::hostingOptions() {
	QDialog dialog(this);
	dialog.setObjectName(QLatin1String("qdMumopolisHosting"));
	dialog.setWindowTitle(tr("Hosting options"));
	auto *layout = new QVBoxLayout(&dialog);

	auto *may = new QCheckBox(tr("This PC may host the group"));
	may->setChecked(!m_hostingChoices.value(QLatin1String("never_host")).toBool());
	layout->addWidget(may);

	auto *startUp = new QCheckBox(tr("Start Mumopolis in the tray when Windows starts"));
	startUp->setChecked(startsWithWindows());
	layout->addWidget(startUp);
#ifndef Q_OS_WIN
	startUp->hide();
#endif

	auto *testing = new QCheckBox(tr("Measure my connection in the background"));
	testing->setChecked(m_hostingChoices.value(QLatin1String("testing")).toBool(true));
	layout->addWidget(testing);
	auto *about = new QLabel(tr("Now and then, while nobody is talking, Mumopolis times an upload to Cloudflare's "
								"speed test and to your friends. Cloudflare sees your internet address."));
	about->setWordWrap(true);
	layout->addWidget(about);

	const double entered  = m_hostingChoices.value(QLatin1String("upload_mbit")).toDouble();
	const double measured = m_hostingChoices.value(QLatin1String("measured_mbit")).toDouble();
	auto *form            = new QFormLayout;
	auto *upload          = new QDoubleSpinBox;
	upload->setRange(0, 100000);
	upload->setDecimals(1);
	upload->setSuffix(tr(" Mbit/s"));
	upload->setSpecialValueText(tr("Measure it"));
	upload->setValue(entered);
	form->addRow(tr("My upload speed"), upload);
	layout->addLayout(form);
	if (entered <= 0) {
		layout->addWidget(
			new QLabel(measured > 0 ? tr("Measured: %1 Mbit/s").arg(measured, 0, 'f', 1) : tr("Not measured yet.")));
	}

	auto *box = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel);
	layout->addWidget(box);
	connect(box, &QDialogButtonBox::accepted, &dialog, &QDialog::accept);
	connect(box, &QDialogButtonBox::rejected, &dialog, &QDialog::reject);
	if (dialog.exec() != QDialog::Accepted) {
		return;
	}
	setStartWithWindows(startUp->isChecked());
	m_controller->send({ { QLatin1String("cmd"), QLatin1String("hosting_settings") },
						 { QLatin1String("never_host"), !may->isChecked() },
						 { QLatin1String("testing"), testing->isChecked() },
						 { QLatin1String("upload_mbit"), upload->value() } });
}

void Panel::setPending(const QJsonArray &people) {
	m_pending->clear();
	for (const QJsonValue &value : people) {
		const QJsonObject person = value.toObject();
		auto *item =
			new QListWidgetItem(tr("%1, code %2").arg(field(person, "name"), field(person, "code")), m_pending);
		item->setData(Qt::UserRole, person);
	}
	if (!people.isEmpty()) {
		m_pending->setCurrentRow(0);
		// VOI-4: closed to the tray, so say it there.
		if (!window()->isVisible() && Global::get().trayIcon) {
			Global::get().trayIcon->showMessage(QLatin1String("Mumopolis"),
												tr("Someone is asking to join your group."));
		}
		show();
		QApplication::alert(window());
	}
	m_requests->setVisible(!people.isEmpty());
}

void Panel::answer(const char *command) {
	const QListWidgetItem *item = m_pending->currentItem();
	if (item) {
		m_controller->send({ { QLatin1String("cmd"), QLatin1String(command) },
							 { QLatin1String("device"), field(item->data(Qt::UserRole).toJsonObject(), "device") } });
	}
}

void Panel::addChat(const QJsonObject &message) {
	const unsigned int channel = static_cast< unsigned int >(message.value(QLatin1String("channel")).toInt());
	if (channel != myChannel()) {
		return;
	}
	const qint64 sent = static_cast< qint64 >(message.value(QLatin1String("sent")).toDouble());
	// One message is one paragraph, so that no one can fake another's line.
	QString text = field(message, "text");
	text.replace(QLatin1Char('\n'), QLatin1Char(' '));
	m_chat->appendPlainText(
		tr("[%1] %2: %3")
			.arg(QDateTime::fromMSecsSinceEpoch(sent).toString(QLatin1String("HH:mm")), field(message, "name"), text));
}

void Panel::sendChat() {
	const QString text = m_line->text().trimmed();
	if (text.isEmpty()) {
		return;
	}
	m_controller->send({ { QLatin1String("cmd"), QLatin1String("chat") },
						 { QLatin1String("channel"), static_cast< int >(myChannel()) },
						 { QLatin1String("text"), text } });
	m_line->clear();
}

void Panel::showInvite(const QString &link) {
	QGuiApplication::clipboard()->setText(link);
	QMessageBox box(QMessageBox::Information, tr("Invite a friend"),
					tr("The invite link is copied. Send it to one friend. It works once, for 24 hours, and you still "
					   "have to let them in."),
					QMessageBox::Ok, this);
	box.setTextFormat(Qt::PlainText);
	box.setDetailedText(link);
	box.exec();
}

void Panel::showProblem(const QString &message) {
	setStatus(tr("Problem: %1.").arg(message));
}

void Panel::memberMenu(const QPoint &where) {
	const QListWidgetItem *item = m_members->itemAt(where);
	if (!item || !m_admin) {
		return;
	}
	const QJsonObject member = item->data(Qt::UserRole).toJsonObject();
	const QString person     = field(member, "person");
	const bool other         = !member.value(QLatin1String("creator")).toBool() && person != m_me;
	const bool admin         = member.value(QLatin1String("admin")).toBool();
	const bool elsewhere     = !m_hostPerson.isEmpty() && person != m_hostPerson;
	if (!other && !elsewhere) {
		return;
	}

	QMenu menu(this);
	QAction *host    = elsewhere ? menu.addAction(tr("Make their PC the host")) : nullptr;
	QAction *promote = other ? menu.addAction(admin ? tr("Stop being admin") : tr("Make admin")) : nullptr;
	QAction *remove  = other ? menu.addAction(tr("Remove from the group")) : nullptr;
	QAction *chosen  = menu.exec(m_members->viewport()->mapToGlobal(where));
	// The list may have changed while the menu was open, so only copies made
	// above are used from here.
	if (!chosen) {
		return;
	}
	if (chosen == host) {
		m_controller->send(
			{ { QLatin1String("cmd"), QLatin1String("move_host") }, { QLatin1String("person"), person } });
	} else if (chosen == promote) {
		m_controller->send({ { QLatin1String("cmd"), QLatin1String("set_admin") },
							 { QLatin1String("person"), person },
							 { QLatin1String("admin"), !admin } });
	} else if (chosen == remove && ask(this, tr("Remove %1 from the group?").arg(field(member, "name")))) {
		m_controller->send({ { QLatin1String("cmd"), QLatin1String("remove") }, { QLatin1String("person"), person } });
	}
}

} // namespace Mumopolis
