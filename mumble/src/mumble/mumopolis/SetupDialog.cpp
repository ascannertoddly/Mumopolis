// MUMOPOLIS: new file.
#include "SetupDialog.h"

#include "Controller.h"

#include <QtCore/QSettings>
#include <QtWidgets/QCheckBox>
#include <QtWidgets/QDialogButtonBox>
#include <QtWidgets/QLabel>
#include <QtWidgets/QLineEdit>
#include <QtWidgets/QPushButton>
#include <QtWidgets/QRadioButton>
#include <QtWidgets/QVBoxLayout>

namespace Mumopolis {

SetupDialog::SetupDialog(const QString &invite, QWidget *parent)
	: QDialog(parent), m_name(new QLineEdit), m_join(new QRadioButton(tr("Join a friend's group"))),
	  m_create(new QRadioButton(tr("Start a new group on this PC"))), m_invite(new QLineEdit(invite)),
	  m_group(new QLineEdit), m_buttons(new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel)) {
	setWindowTitle(tr("Set up Mumopolis"));
	setMinimumWidth(460);

	QSettings settings;
	m_name->setMaxLength(32);
	m_name->setText(settings.value(QLatin1String("mumopolis/name")).toString());
	m_invite->setPlaceholderText(tr("Paste the invite link here"));
	m_group->setMaxLength(32);
	m_group->setPlaceholderText(tr("Group name, for example Raid night"));
	m_join->setChecked(true);

	auto *localOnly = new QCheckBox(tr("Only connect on my home network"));
	localOnly->setChecked(settings.value(QLatin1String("mumopolis/localOnly"), false).toBool());

	auto *startUp = new QCheckBox(tr("Start Mumopolis in the tray when Windows starts"));
	startUp->setChecked(startsWithWindows());
#ifndef Q_OS_WIN
	startUp->hide();
#endif

	auto *privacy = new QLabel(
		tr("Friends in your group can see your internet address. Text chat is private to the group. The friend who "
		   "hosts could technically listen to voice. Unless you tick the box above, Mumopolis asks ipify.org for "
		   "your address, uses public servers run by Google and Cloudflare to get through routers, measures your "
		   "upload speed with Cloudflare's speed test (you can turn that off in Hosting options), and leaves "
		   "encrypted notes with your address on the public BitTorrent lookup network, so that your group can find "
		   "you again."));
	privacy->setWordWrap(true);

	auto *layout = new QVBoxLayout(this);
	layout->addWidget(new QLabel(tr("Your name, as friends will see it")));
	layout->addWidget(m_name);
	layout->addSpacing(12);
	layout->addWidget(m_join);
	layout->addWidget(m_invite);
	layout->addWidget(m_create);
	layout->addWidget(m_group);
	layout->addSpacing(12);
	layout->addWidget(localOnly);
	layout->addWidget(startUp);
	layout->addWidget(privacy);
	layout->addWidget(m_buttons);

	connect(m_buttons, &QDialogButtonBox::accepted, this, [this, localOnly, startUp]() {
		QSettings stored;
		stored.setValue(QLatin1String("mumopolis/name"), myName());
		const bool changed =
			stored.value(QLatin1String("mumopolis/localOnly"), false).toBool() != localOnly->isChecked();
		stored.setValue(QLatin1String("mumopolis/localOnly"), localOnly->isChecked());
		if (changed) {
			localOnly->setToolTip(tr("Takes effect when Mumopolis restarts"));
		}
		setStartWithWindows(startUp->isChecked());
		accept();
	});
	connect(m_buttons, &QDialogButtonBox::rejected, this, &QDialog::reject);
	for (QLineEdit *field : { m_name, m_invite, m_group }) {
		connect(field, &QLineEdit::textChanged, this, [this]() { check(); });
	}
	connect(m_join, &QRadioButton::toggled, this, [this]() { check(); });
	check();
}

void SetupDialog::check() {
	m_invite->setEnabled(joining());
	m_group->setEnabled(!joining());
	const bool complete =
		!myName().isEmpty()
		&& (joining() ? inviteLink().startsWith(QLatin1String("mumopolis://join/")) : !groupName().isEmpty());
	m_buttons->button(QDialogButtonBox::Ok)->setEnabled(complete);
}

QString SetupDialog::myName() const {
	return m_name->text().trimmed();
}

bool SetupDialog::joining() const {
	return m_join->isChecked();
}

QString SetupDialog::groupName() const {
	return m_group->text().trimmed();
}

QString SetupDialog::inviteLink() const {
	return m_invite->text().trimmed();
}

} // namespace Mumopolis
