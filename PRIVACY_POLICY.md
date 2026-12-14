# Приватність

**Українська** · [English](#privacy-english)

Протокол створено, щоб наради лишалися на вашому комп'ютері.

**Лишається на вашому Mac:** записи, стенограми, голосові відбитки, словник, виправлення та документи. Розпізнавання, розділення голосів, навчання моделі та документ виконують локальні моделі.

**Телеметрії немає:** програма не надсилає даних про використання.

**Коли програма звертається до мережі:**
- завантаження моделей під час першого запуску (з Hugging Face) або модуля навчання (з GitHub), якщо їх не встановлено з папки;
- перевірка оновлень раз на день (увімкнена за замовчуванням, вимикається в Налаштування → «Про програму»); програма запитує в GitHub номер останньої версії і нічого не надсилає про вас;
- нагадування з календаря, лише якщо ви додали його адресу;
- нарада Google Meet у вікні програми працює через Google так само, як у браузері;
- звіти на сервер звітів вашої організації, лише якщо ви ввели його код підключення (див. нижче);
- надсилання документа в Citadel, лише після натискання кнопки «Citadel» (див. нижче).

**Журнал і звіти про проблему:** програма веде технічний журнал на вашому Mac (у `~/Library/Logs/ua.protokol.app`; дні до вчорашнього стискаються і зберігаються, доки всі разом не перевищать 300 МБ, тоді видаляються найстаріші), короткий журнал біля кожного запису та лічильники за днями і версіями (хвилини роботи, запуски, збої, записи, помилки за частинами програми, час на кожному екрані та натискання кнопок, названих лише словами інтерфейсу). У них немає мовлення, тексту стенограми чи документа, назв нарад, імен учасників і назв звукових пристроїв. Нічого не надсилається само: коли ви вибираєте «Надіслати звіт…», програма збирає журнал, лічильники та числа про роботу з кожною нарадою (без назв і тексту) в один zip-файл на робочому столі, показує кожен файл до збереження, а передаєте його ви самі. Журнал можна очистити в Налаштування → «Дані».

**Сервер звітів (необов'язково):** організація може дати код підключення до власного сервера звітів. Після його введення форма звіту пропонує «Надіслати», а також можна увімкнути щотижневий звіт про роботу. Кожен звіт шифрується на Mac ключем цього сервера, тому поштова скринька, через яку він проходить, не може його прочитати. Програма надсилає лише файл звіту і нічого не читає з сервера, окрім відповіді, чи звіт прийнято. Підключення можна видалити в Налаштуваннях будь-коли.

**Citadel (необов'язково):** якщо організація користується системою Citadel, затверджений документ можна надіслати туди кнопкою «Citadel». Надсилаються лише блоки документа під іменами людей, без пошти та без звуку. З'єднання лише https і лише з сервером, сертифікат якого запам'ятовано під час підключення; кожен запит підписано секретом, що зберігається у «Зв'язці ключів» macOS. Без підключення нічого не надсилається.

Будь-яку нараду та її файли можна видалити в програмі.

---

<a id="privacy-english"></a>

# Privacy (English)

Protokol is built to keep meetings on your computer.

**Stays on your Mac:** recordings, transcripts, speaker voices, the dictionary, corrections and documents. Recognition, speaker separation, model training and the document are done by local models.

**No telemetry:** the app sends no usage data.

**Network use:**
- downloading the models on first run (from Hugging Face) and the training module (from GitHub), unless they are installed from a folder;
- checking for updates once a day (on by default, can be turned off in Settings → «Про програму»); the check asks GitHub for the latest version number and sends nothing about you;
- calendar reminders, only if you add a calendar address;
- a Google Meet meeting in the app's window works through Google, as it does in a browser;
- sending reports to your organisation's report server, only if you enter its connection code (see below);
- sending a document to Citadel, only after you press the «Citadel» button (see below).

**Journal and problem reports:** the app keeps a technical journal on your Mac (in `~/Library/Logs/ua.protokol.app`; days before yesterday are compressed and kept until all of them reach 300 MB, then the oldest go), a short journal next to each recording, and counts per day and version (minutes open, starts, crashes, recordings, errors by part of the app, time on each screen and presses per button, named only by the interface's own words). They hold no speech, transcript or document text, meeting titles, participant names or sound device names. Nothing is sent by itself: when you choose «Надіслати звіт…», the app gathers the journal, these counts and numbers about the work with each meeting (no titles or text) into one zip file on your Desktop, shows every file before saving, and you pass it on yourself if you wish. The journal can be emptied in Settings → «Дані».

**Report server (optional):** an organisation can give its own report server's connection code. Once it is entered, the report form also offers «Надіслати», and a weekly report about the work can be switched on. Each report is encrypted on the Mac for that server's key before it leaves, so the mailbox it passes through cannot read it. The app sends only the report file; it reads nothing back from the server except whether the report was accepted. The connection can be removed in Settings at any time.

**Citadel (optional):** if an organisation uses the Citadel system, an approved document can be sent there with the «Citadel» button. Only the document's blocks under people's names are sent, with no email addresses and no sound. The connection is https only and only to the server whose certificate was remembered when connecting; every request is signed with a secret kept in the macOS Keychain. Without a connection nothing is sent.

You can delete any meeting and its files in the app.
