/** The sidebar owns the rename / delete dialogs; other screens ask it through these window events */
export const RENAME_MEETING_EVENT = 'protokol:rename-meeting';
export const DELETE_MEETING_EVENT = 'protokol:delete-meeting';

/** Asks an open «Записи» page to switch its filter; the page reads ?filter= only when it mounts */
export const RECORDS_FILTER_EVENT = 'protokol:records-filter';

/** «Ще N записи» in the sidebar and «Усі записи, що потребують уваги» on «Сьогодні»: «Записи» filtered to the records that need attention, also when that page is already open */
export function openAttentionRecords(router: { push: (href: string) => void }) {
  router.push('/protocols?filter=attention');
  window.dispatchEvent(new CustomEvent(RECORDS_FILTER_EVENT, { detail: 'attention' }));
}
