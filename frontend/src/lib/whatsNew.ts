/**
 * «Що нового»: what each version brought, in the words of the person who
 * uses the app (not of the code). The window shows it once after an update
 * and any time from Довідка → «Що нового».
 *
 * Every release adds its entry at the top: a Rust test (whats_new.rs) fails
 * when the app's version has none. Three to six points, each a short title
 * and one or two plain sentences; the most useful change first.
 */

export type WhatsNewIcon = 'speakers' | 'document' | 'mic' | 'settings' | 'privacy' | 'news' | 'report' | 'flag' | 'server' | 'lock';

export interface WhatsNewItem {
  icon: WhatsNewIcon;
  title: string;
  text: string;
}

export interface WhatsNewRelease {
  version: string;
  /** ISO date of the release */
  date: string;
  items: WhatsNewItem[];
}

/** Newest first */
export const RELEASES: WhatsNewRelease[] = [
  {
    version: '0.4.23',
    date: '2026-12-13',
    items: [
      {
        icon: 'lock',
        title: 'Дозволи більше не скидаються',
        text: 'Програма тепер має власний підпис. Після цього оновлення macOS востаннє попросить дозвіл на мікрофон і звук Mac, далі дозволи зберігаються з версії у версію.',
      },
      {
        icon: 'document',
        title: 'Документ готується швидше',
        text: 'Модель отримує лише ті рядки словника, що трапляються в нараді, а не весь словник. З великим словником документ готується помітно швидше.',
      },
      {
        icon: 'speakers',
        title: 'Видно, скільки чекати на спікерів',
        text: 'Щойно запис завершено, біля кроку «Спікери» видно, скільки приблизно хвилин лишилося. Оцінка спирається на те, скільки часу цей Mac витрачав на попередні наради.',
      },
      {
        icon: 'mic',
        title: 'Менше випадкових перерв',
        text: 'Поки запис завершується, ще одне натискання «Завершити» нічого не робить, і спікери визначаються як звичайно. Оновлення, встановлене під час навчання моделі, пропонує перезапуск лише після навчання.',
      },
      {
        icon: 'mic',
        title: 'Видно, що записується',
        text: 'Кнопка біля «Почати запис» називає словами, що потрапить у запис: «Мікрофон і звук Mac», «Лише мікрофон» або «Лише звук Mac». Звук, що грає на Mac (голоси співрозмовників у Zoom, Meet, Teams), тепер скрізь називається «звук Mac».',
      },
      {
        icon: 'mic',
        title: 'Смужка для звуку Mac',
        text: 'У списку «Що записувати» тепер дві смужки: для мікрофона і для звуку Mac. Увімкніть будь-яке відео, і смужка покаже, що звук Mac чути. Поки список відкритий, macOS показує свій значок запису звуку.',
      },
      {
        icon: 'settings',
        title: 'Рівна колонка станів',
        text: 'У «Записах» усі позначки стану однакової ширини, значок і текст стоять в одну лінію. Скільки хвилин лишилося до готового документа, видно під назвою запису. Запис, у якому не розпізнано жодного слова, позначено «Без тексту».',
      },
      {
        icon: 'settings',
        title: 'Рівніша сторінка наради',
        text: 'Імена в стенограмі стоять в один рядок, однією колонкою за будь-якої ширини вікна. Під час запису у вузькому вікні стенограма наживо лишається вгорі, а «Звук» і «Після запису» під нею. Кнопки без підписів мають один розмір.',
      },
    ],
  },
  {
    version: '0.4.22',
    date: '2026-12-12',
    items: [
      {
        icon: 'settings',
        title: 'Бічна панель змінює ширину',
        text: 'Край бічної панелі можна потягнути мишкою, щоб зробити її вужчою або ширшою. Подвійне клацання по краю повертає звичайну ширину. Вибрана ширина зберігається.',
      },
      {
        icon: 'settings',
        title: 'Спокійніша бічна панель',
        text: 'Тонші значки, усі рядки на одній сітці. Записи, що потребують уваги, займають один рядок зі значком стану; сам стан видно в підказці.',
      },
      {
        icon: 'settings',
        title: 'Рівний список записів',
        text: 'Список «Записи» має один вигляд за будь-якої ширини вікна: дата під назвою, стан праворуч. Пошук і фільтр завжди в одному рядку.',
      },
      {
        icon: 'settings',
        title: 'Вигляд для macOS 27',
        text: 'На macOS 27 бічна панель іде від краю до краю вікна з тонкою лінією, як у Finder, а кути вікна такі, як у системі. На macOS 26 панель лишається плаваючою.',
      },
      {
        icon: 'settings',
        title: 'Звичайна стрілка над кнопками',
        text: 'Над кнопками вказівник лишається стрілкою, як в інших програмах Mac.',
      },
    ],
  },
  {
    version: '0.4.20',
    date: '2026-12-12',
    items: [
      {
        icon: 'mic',
        title: 'Кнопка запису в одному місці',
        text: 'Почати запис, відкрити Google Meet або імпортувати аудіо можна на сторінках «Сьогодні» і «Записи». Під час запису в бічній панелі видно час і кнопку «Завершити».',
      },
      {
        icon: 'settings',
        title: 'Сторінки тримають форму у вузькому вікні',
        text: 'Кнопки вгорі «Сьогодні», «Записів» і сторінки запису завжди в одному рядку, а «Останні записи» не виходять за край картки.',
      },
    ],
  },
  {
    version: '0.4.19',
    date: '2026-12-12',
    items: [
      {
        icon: 'settings',
        title: 'Налаштування в окремому вікні',
        text: 'Сім вкладок: Загальні, Запис, Наради, Стенограма, Документ, Дані, Про програму. Відкрити: ⌘, або «Налаштування…» внизу бічної панелі.',
      },
      {
        icon: 'news',
        title: 'Нова бічна панель',
        text: 'Угорі кнопка «Новий запис»: почати запис, Google Meet або імпорт аудіо. Під час запису на ній видно час і кнопку «Завершити». Нижче показано записи, що потребують уваги, а внизу кнопки «Надіслати звіт…» та «Налаштування…».',
      },
      {
        icon: 'report',
        title: 'Одна форма звіту зі знімками екрана',
        text: 'До звіту можна додати кілька знімків: перетягнути, вставити ⌘V або вибрати файл. Під час надсилання видно кроки, а в кінці сказано, чи звіт надіслано і о котрій.',
      },
      {
        icon: 'document',
        title: 'Доповідь копіюється без імені',
        text: 'Кнопка копіювання біля доповіді спікера копіює лише текст, без імені, щоб вставити його в пункт порядку денного.',
      },
      {
        icon: 'settings',
        title: 'Вигляд як у macOS 26',
        text: 'Бічна панель прозора, як у Mail і Finder, кути панелі повторюють кути вікна. Кнопки, поля та заголовки мають ті самі розміри, що в macOS. Попередження про числа видно внизу документа.',
      },
    ],
  },
  {
    version: '0.4.18',
    date: '2026-12-12',
    items: [
      {
        icon: 'speakers',
        title: 'Спікери розпізнаються після кожного запису',
        text: 'Якщо запис зупинено одночасно з вікна Meet і з головного вікна, стенограма більше не виходить без спікерів.',
      },
      {
        icon: 'document',
        title: 'Документи створюються по черзі',
        text: 'Поки готується документ однієї наради, наступний чекає з позначкою «Документ у черзі». Раніше два документи одночасно могли не створитися.',
      },
      {
        icon: 'mic',
        title: 'Мікрофон як у macOS',
        text: 'Запис іде з мікрофона, який активний у macOS: підключили навушники перед нарадою, і Протокол записує з них. Назву мікрофона видно на екрані запису.',
      },
      {
        icon: 'settings',
        title: 'Налаштування: одразу повністю і в одному стилі',
        text: 'Розділ з’являється цілим, а не частинами. Моделі та пристрої показано такими самими рядками, як решту налаштувань.',
      },
      {
        icon: 'privacy',
        title: 'У звіті немає назв пристроїв',
        text: 'Назви навушників та інших пристроїв, де часто є ім’я власника, не потрапляють у журнал і звіт.',
      },
      {
        icon: 'news',
        title: 'Вікно «Що нового»',
        text: 'Після кожного оновлення це вікно показує, що змінилося. Відкрити його знову: Довідка → «Що нового».',
      },
    ],
  },
  {
    version: '0.4.17',
    date: '2026-12-12',
    items: [
      {
        icon: 'server',
        title: 'Звіт на сервер організації однією кнопкою',
        text: 'Після підключення в Налаштуваннях → Конфіденційність у формі звіту з’являється кнопка «Надіслати».',
      },
      {
        icon: 'lock',
        title: 'Звіт шифрується на цьому Mac',
        text: 'Прочитати його може лише сервер організації. Без коду підключення програма нічого не надсилає.',
      },
    ],
  },
  {
    version: '0.4.16',
    date: '2026-12-11',
    items: [
      {
        icon: 'report',
        title: 'Єдиний звіт про роботу програми',
        text: 'Довідка → «Звіт про роботу програми…» збирає один файл без звуку, текстів і назв нарад.',
      },
      {
        icon: 'flag',
        title: 'Прапорець «Позначити проблему»',
        text: 'Кнопка вгорі бічної панелі або ⇧⌘P: коротко описати, що мало статися і що сталося.',
      },
    ],
  },
];

const SEEN_KEY = 'protokol-whats-new-seen';
export const OPEN_EVENT = 'protokol:whats-new';

/** 0.4.18 vs 0.4.9: by numbers, not by letters */
export function compareVersions(a: string, b: string): number {
  const pa = a.split('.').map((n) => parseInt(n, 10) || 0);
  const pb = b.split('.').map((n) => parseInt(n, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return d;
  }
  return 0;
}

export function seenVersion(): string | null {
  try {
    return localStorage.getItem(SEEN_KEY);
  } catch {
    return null;
  }
}

export function markSeen(version: string) {
  try {
    if (version) localStorage.setItem(SEEN_KEY, version);
  } catch {
    /* the window then shows again after the next start */
  }
}

/**
 * What to show after an update to `current`: every release newer than the
 * one seen last (a person who skipped versions sees them all). With nothing
 * seen yet (an update from a version older than this window), the current
 * release alone.
 */
export function releasesToShow(current: string, seen: string | null, all: WhatsNewRelease[] = RELEASES): WhatsNewRelease[] {
  if (!current || seen === current) return [];
  const upTo = all.filter((r) => compareVersions(r.version, current) <= 0);
  if (!seen) return upTo.slice(0, 1).filter((r) => r.version === current);
  // An older copy opened after a newer one: nothing new to tell
  if (compareVersions(seen, current) > 0) return [];
  return upTo.filter((r) => compareVersions(r.version, seen) > 0);
}

/** «12 грудня 2026» */
export function releaseDate(iso: string): string {
  const d = new Date(`${iso}T12:00:00`);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleDateString('uk-UA', { day: 'numeric', month: 'long', year: 'numeric' }).replace(/\s*р\.$/, '');
}
