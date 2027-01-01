// MUMOPOLIS: new file.
#include "ChatDialogs.h"

#include "ChatWidgets.h"

#include <QtCore/QSet>
#include <QtCore/QSettings>
#include <QtGui/QIcon>
#include <QtGui/QPixmap>
#include <QtWidgets/QCheckBox>
#include <QtWidgets/QComboBox>
#include <QtWidgets/QDialog>
#include <QtWidgets/QDialogButtonBox>
#include <QtWidgets/QFileDialog>
#include <QtWidgets/QFormLayout>
#include <QtWidgets/QGridLayout>
#include <QtWidgets/QLabel>
#include <QtWidgets/QLineEdit>
#include <QtWidgets/QListWidget>
#include <QtWidgets/QMenu>
#include <QtWidgets/QPushButton>
#include <QtWidgets/QSpinBox>
#include <QtWidgets/QTabWidget>
#include <QtWidgets/QToolButton>
#include <QtWidgets/QVBoxLayout>

namespace Mumopolis {

namespace {
	QString field(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toString();
	}

	bool flag(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toBool();
	}

	int count(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toInt();
	}

	QDialogButtonBox *buttons(QDialog *dialog) {
		auto *box = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel);
		QObject::connect(box, &QDialogButtonBox::accepted, dialog, &QDialog::accept);
		QObject::connect(box, &QDialogButtonBox::rejected, dialog, &QDialog::reject);
		return box;
	}

	QSpinBox *days(int value) {
		auto *spin = new QSpinBox;
		spin->setRange(0, 36500);
		spin->setSuffix(QObject::tr(" days"));
		spin->setSpecialValueText(QObject::tr("Keep for good"));
		spin->setValue(value);
		return spin;
	}

	QLabel *note(const QString &text) {
		auto *label = new QLabel(text);
		label->setTextFormat(Qt::PlainText);
		label->setWordWrap(true);
		return label;
	}

	QListWidget *ticks(const QHash< QString, QString > &people, const QSet< QString > &ticked) {
		auto *list = new QListWidget;
		for (auto person = people.constBegin(); person != people.constEnd(); ++person) {
			auto *item = new QListWidgetItem(person.value(), list);
			item->setData(Qt::UserRole, person.key());
			item->setCheckState(ticked.contains(person.key()) ? Qt::Checked : Qt::Unchecked);
		}
		list->sortItems();
		return list;
	}

	QStringList ticked(const QListWidget *list) {
		QStringList chosen;
		for (int i = 0; i < list->count(); ++i) {
			if (list->item(i)->checkState() == Qt::Checked) {
				chosen << list->item(i)->data(Qt::UserRole).toString();
			}
		}
		return chosen;
	}
} // namespace

StickerChoice pickSticker(QWidget *anchor, Pictures *pictures, const QJsonArray &group, bool customAllowed) {
	QDialog popup(anchor, Qt::Popup);
	auto *layout = new QVBoxLayout(&popup);
	StickerChoice choice;
	constexpr int columns = 4;

	auto *ours = new QGridLayout;
	for (int i = 0; i < builtInStickers(); ++i) {
		auto *button = new QToolButton;
		button->setIcon(QIcon(QPixmap::fromImage(builtInSticker(i))));
		button->setIconSize(QSize(64, 64));
		button->setAutoRaise(true);
		QObject::connect(button, &QToolButton::clicked, &popup, [&popup, &choice, i]() {
			choice.builtIn = i;
			popup.accept();
		});
		ours->addWidget(button, i / columns, i % columns);
	}
	layout->addLayout(ours);

	if (!group.isEmpty()) {
		layout->addWidget(note(QObject::tr("The group's stickers")));
		auto *theirs = new QGridLayout;
		for (int i = 0; i < group.size(); ++i) {
			const QJsonObject sticker = group[i].toObject();
			auto *picture      = new PictureLabel(pictures, sticker.value(QLatin1String("picture")).toObject(), 64);
			const QString id   = field(sticker, "id");
			const bool removes = flag(sticker, "can_remove");
			picture->setCursor(Qt::PointingHandCursor);
			picture->setToolTip(field(sticker, "name").toHtmlEscaped());
			QObject::connect(picture, &PictureLabel::clicked, &popup, [&popup, &choice, id]() {
				choice.custom = id;
				popup.accept();
			});
			if (removes) {
				picture->setContextMenuPolicy(Qt::CustomContextMenu);
				QObject::connect(picture, &QWidget::customContextMenuRequested, &popup,
								 [&popup, &choice, id, picture](const QPoint &where) {
									 QMenu menu;
									 QAction *remove = menu.addAction(QObject::tr("Remove this sticker"));
									 if (menu.exec(picture->mapToGlobal(where)) == remove) {
										 choice.remove = id;
										 popup.accept();
									 }
								 });
			}
			theirs->addWidget(picture, i / columns, i % columns);
		}
		layout->addLayout(theirs);
	}
	if (customAllowed) {
		auto *add = new QPushButton(QObject::tr("Add a sticker…"));
		add->setAutoDefault(false);
		QObject::connect(add, &QPushButton::clicked, &popup, [&popup, &choice]() {
			choice.add = true;
			popup.accept();
		});
		layout->addWidget(add);
	}
	popup.adjustSize();
	popup.move(anchor->mapToGlobal(QPoint(0, -popup.sizeHint().height())));
	popup.exec();
	return choice;
}

QStringList pickPeople(QWidget *parent, const QString &title, const QHash< QString, QString > &people, QString *name) {
	QDialog dialog(parent);
	dialog.setWindowTitle(title);
	auto *layout      = new QVBoxLayout(&dialog);
	QLineEdit *line   = nullptr;
	QListWidget *list = nullptr;
	if (name) {
		layout->addWidget(note(QObject::tr("Name of the chat")));
		line = new QLineEdit;
		line->setMaxLength(32);
		layout->addWidget(line);
		layout->addWidget(note(QObject::tr("Who is in it")));
		list = ticks(people, {});
	} else {
		list = new QListWidget;
		for (auto person = people.constBegin(); person != people.constEnd(); ++person) {
			auto *item = new QListWidgetItem(person.value(), list);
			item->setData(Qt::UserRole, person.key());
		}
		list->sortItems();
		QObject::connect(list, &QListWidget::itemDoubleClicked, &dialog, &QDialog::accept);
	}
	layout->addWidget(list);
	if (people.isEmpty()) {
		layout->addWidget(note(QObject::tr("Nobody else is in the group yet.")));
	}
	layout->addWidget(buttons(&dialog));
	if (dialog.exec() != QDialog::Accepted) {
		return {};
	}
	if (name) {
		*name = line->text().trimmed();
		return ticked(list);
	}
	return list->currentItem() ? QStringList{ list->currentItem()->data(Qt::UserRole).toString() } : QStringList();
}

AvatarChoice pickAvatar(QWidget *parent, const QByteArray &current, bool thisGroup) {
	QDialog dialog(parent);
	dialog.setWindowTitle(QObject::tr("My picture"));
	auto *layout  = new QVBoxLayout(&dialog);
	auto *preview = new QLabel;
	preview->setFixedSize(128, 128);
	preview->setAlignment(Qt::AlignCenter);
	preview->setFrameShape(QFrame::StyledPanel);
	QPixmap shown;
	if (shown.loadFromData(current)) {
		preview->setPixmap(shown.scaled(128, 128, Qt::KeepAspectRatio, Qt::SmoothTransformation));
	} else {
		preview->setText(QObject::tr("None"));
	}
	layout->addWidget(preview, 0, Qt::AlignHCenter);
	auto *only = new QCheckBox(QObject::tr("Only for this group"));
	only->setChecked(thisGroup);
	layout->addWidget(only);

	AvatarChoice choice;
	auto *choose = new QPushButton(QObject::tr("Choose a picture…"));
	auto *remove = new QPushButton(QObject::tr("Remove"));
	auto *cancel = new QPushButton(QObject::tr("Cancel"));
	remove->setEnabled(!current.isEmpty());
	layout->addWidget(choose);
	layout->addWidget(remove);
	layout->addWidget(cancel);
	QObject::connect(choose, &QPushButton::clicked, &dialog, [&]() {
		choice.path = QFileDialog::getOpenFileName(&dialog, QObject::tr("Choose a picture"), QString(),
												   QObject::tr("Pictures (*.png *.jpg *.jpeg *.gif *.webp)"));
		if (!choice.path.isEmpty()) {
			choice.changed = true;
			dialog.accept();
		}
	});
	QObject::connect(remove, &QPushButton::clicked, &dialog, [&]() {
		choice.changed = true;
		dialog.accept();
	});
	QObject::connect(cancel, &QPushButton::clicked, &dialog, &QDialog::reject);
	dialog.exec();
	choice.thisGroup = only->isChecked();
	return choice;
}

QList< QJsonObject > chatSettings(QWidget *parent, const QJsonObject &settings,
								  const QHash< QString, QString > &members, const QString &me) {
	QDialog dialog(parent);
	dialog.setObjectName(QLatin1String("qdMumopolisChatSettings"));
	dialog.setWindowTitle(QObject::tr("Chat settings"));
	auto *layout = new QVBoxLayout(&dialog);
	auto *tabs   = new QTabWidget;
	layout->addWidget(tabs);
	QSettings store;
	const bool admin   = flag(settings, "admin");
	const bool creator = flag(settings, "creator");

	auto *mine   = new QWidget;
	auto *own    = new QFormLayout(mine);
	auto *direct = days(count(settings, "direct_days"));
	own->addRow(QObject::tr("Keep direct messages"), direct);
	own->addRow(note(QObject::tr("This is for your PC only. Messages still waiting to reach someone are never "
								 "removed.")));
	auto *notify = new QCheckBox(QObject::tr("Show a notification for new messages"));
	notify->setChecked(store.value(QLatin1String("mumopolis/notify"), true).toBool());
	own->addRow(notify);
	auto *notifyText = new QCheckBox(QObject::tr("Show the message in the notification"));
	notifyText->setChecked(store.value(QLatin1String("mumopolis/notifyText"), true).toBool());
	own->addRow(notifyText);
	auto *animations = new QCheckBox(QObject::tr("Play animated stickers and pictures"));
	animations->setChecked(animationsOn());
	own->addRow(animations);
	auto *textSize = new QComboBox;
	textSize->addItem(QObject::tr("Default"), 0);
	for (const int size : { 10, 11, 12, 13, 14, 16, 18, 20, 24 }) {
		textSize->addItem(QObject::tr("%1 pt").arg(size), size);
	}
	textSize->setCurrentIndex(qMax(0, textSize->findData(chatTextSize())));
	own->addRow(QObject::tr("Chat text size"), textSize);
	tabs->addTab(mine, QObject::tr("Me"));

	auto *theirs  = new QWidget;
	auto *group   = new QFormLayout(theirs);
	auto *history = days(count(settings, "history_days"));
	history->setEnabled(admin);
	group->addRow(QObject::tr("Keep channel and private chat messages"), history);
	auto *share = new QCheckBox(QObject::tr("New members can read older messages"));
	share->setChecked(flag(settings, "share_history"));
	share->setEnabled(admin);
	group->addRow(share);

	auto *who = new QComboBox;
	who->addItem(QObject::tr("Only the group's creator"));
	who->addItem(QObject::tr("The creator and chosen people"));
	who->addItem(QObject::tr("Everyone"));
	QSet< QString > makers;
	for (const QJsonValue &person : settings.value(QLatin1String("channel_makers")).toArray()) {
		makers.insert(person.toString());
	}
	const int before = flag(settings, "everyone_makes_channels") ? 2 : makers.isEmpty() ? 0 : 1;
	who->setCurrentIndex(before);
	who->setEnabled(creator);
	group->addRow(QObject::tr("Who can make channels"), who);
	QHash< QString, QString > others = members;
	if (creator) {
		others.remove(me);
	}
	QListWidget *chosen = ticks(others, makers);
	chosen->setMaximumHeight(120);
	chosen->setEnabled(creator);
	// Hidden, not "set visible": a widget not yet in the window would flash up
	// as a window of its own.
	if (before != 1) {
		chosen->hide();
	}
	group->addRow(chosen);
	QObject::connect(who, &QComboBox::currentIndexChanged, &dialog,
					 [chosen](int index) { chosen->setVisible(index == 1); });
	auto *stickers = new QCheckBox(QObject::tr("Members can add their own stickers"));
	stickers->setChecked(flag(settings, "custom_stickers"));
	stickers->setEnabled(creator);
	group->addRow(stickers);
	if (!admin) {
		group->addRow(note(QObject::tr("Only the group's creator and admins can change these.")));
	}
	tabs->addTab(theirs, QObject::tr("This group"));

	auto *advanced = new QWidget;
	auto *rest     = new QFormLayout(advanced);
	auto *space    = new QSpinBox;
	space->setRange(1, 1000000);
	space->setSuffix(QObject::tr(" MB"));
	space->setValue(count(settings, "held_limit_mb"));
	rest->addRow(QObject::tr("Space for waiting messages"), space);
	rest->addRow(note(QObject::tr("How much this PC holds, when it hosts, for people who are away. When it is full, "
								  "new messages wait on their sender's PC. Nothing already held is deleted.")));
	tabs->addTab(advanced, QObject::tr("Advanced"));

	layout->addWidget(buttons(&dialog));
	if (dialog.exec() != QDialog::Accepted) {
		return {};
	}
	store.setValue(QLatin1String("mumopolis/notify"), notify->isChecked());
	store.setValue(QLatin1String("mumopolis/notifyText"), notifyText->isChecked());
	setAnimationsOn(animations->isChecked());
	setChatTextSize(textSize->currentData().toInt());

	QList< QJsonObject > commands;
	const auto command = [](const char *name) { return QJsonObject{ { QLatin1String("cmd"), QLatin1String(name) } }; };
	if (direct->value() != count(settings, "direct_days") || space->value() != count(settings, "held_limit_mb")) {
		QJsonObject change = command("my_settings");
		change.insert(QLatin1String("direct_days"), direct->value());
		change.insert(QLatin1String("held_limit_mb"), space->value());
		commands << change;
	}
	if (admin
		&& (history->value() != count(settings, "history_days")
			|| share->isChecked() != flag(settings, "share_history"))) {
		QJsonObject change = command("history");
		change.insert(QLatin1String("days"), history->value());
		change.insert(QLatin1String("share_with_new"), share->isChecked());
		commands << change;
	}
	if (creator) {
		const QStringList now = who->currentIndex() == 1 ? ticked(chosen) : QStringList();
		if (who->currentIndex() != before || QSet< QString >(now.begin(), now.end()) != makers) {
			QJsonObject change = command("channel_makers");
			change.insert(QLatin1String("everyone"), who->currentIndex() == 2);
			change.insert(QLatin1String("people"), QJsonArray::fromStringList(now));
			commands << change;
		}
		if (stickers->isChecked() != flag(settings, "custom_stickers")) {
			QJsonObject change = command("custom_stickers");
			change.insert(QLatin1String("on"), stickers->isChecked());
			commands << change;
		}
	}
	return commands;
}

} // namespace Mumopolis
