// MUMOPOLIS: new file. The first-run questions (INS-3): a name, then a new
// group or an invite, and what others can see.
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_SETUPDIALOG_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_SETUPDIALOG_H_

#include <QtWidgets/QDialog>

class QDialogButtonBox;
class QLineEdit;
class QRadioButton;

namespace Mumopolis {

class SetupDialog : public QDialog {
	Q_OBJECT
	Q_DISABLE_COPY(SetupDialog)

public:
	SetupDialog(const QString &invite, QWidget *parent);

	QString myName() const;
	bool joining() const;
	QString groupName() const;
	QString inviteLink() const;

private:
	void check();

	QLineEdit *m_name;
	QRadioButton *m_join;
	QRadioButton *m_create;
	QLineEdit *m_invite;
	QLineEdit *m_group;
	QDialogButtonBox *m_buttons;
};

} // namespace Mumopolis

#endif
