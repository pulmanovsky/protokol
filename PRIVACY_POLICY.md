# Privacy

Protokol is built to keep meetings on your computer.

**Stays on your Mac:** recordings, transcripts, speaker voices, the dictionary, corrections and documents. Recognition, speaker separation and the document are made by local models.

**No telemetry:** the app sends no usage data.

**Network use:**
- downloading the models on first run (from Hugging Face), unless they are installed from a folder;
- checking for updates once a day (on by default, can be turned off in Settings); the check asks GitHub for the latest version number and sends nothing about you;
- calendar reminders, only if you add a calendar address;
- sending reports to your organisation's report server, only if you enter its connection code in Settings → Конфіденційність (see below).

**Journal and problem reports:** the app keeps a technical journal on your Mac (in `~/Library/Logs/ua.protokol.app`; days before yesterday are compressed and kept until all of them reach 300 MB, then the oldest go), a short journal next to each recording, and a chronicle of counts per day and version (minutes open, starts, crashes, recordings, errors by part of the app, time on each screen and presses per button, named only by the interface's own words). They hold no speech, transcript or document text, meeting titles, participant names or sound device names. Nothing is sent: when you choose «Повідомити про проблему…» or «Звіт про роботу програми…», the app gathers the journal, these counts and numbers about the work with each meeting (no titles or text) into one zip file on your Desktop, shows every file before saving, and you pass it on yourself if you wish. The journal can be emptied in Settings → Конфіденційність.

**Report server (optional):** an organisation can give its own report server's connection code. Once it is entered, the report form also offers «Надіслати», and a weekly report about the work can be switched on. Each report is encrypted on the Mac for that server's key before it leaves, so the mailbox it passes through cannot read it. The app sends only the report file; it reads nothing back from the server except whether the report was accepted. The connection can be removed in Settings at any time.

You can delete any meeting and its files in the app.
