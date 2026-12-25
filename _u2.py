import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

apply('crates/teachflow-app/ui/words.js', [
    ('''    screen_page: 'Screen', screen_nothing: 'Nothing is open on Teachflow’s own screen. Programs that Teachflow starts show up here.',''',
     '''    screen_page: 'Screen', screen_nothing: 'Nothing is open on Teachflow’s own screen. Programs that Teachflow starts show up here.',
    screen_hint: 'Teachflow’s own screen. You can click and type here while Teachflow is not working on it.',
    signed_in_to: 'signed in', sign_in_failed_short: 'not signed in', signin_need_fields: 'Fill in the login and the password.',
    signin_type_hint: 'There is no saved login for this site. Type it once and Teachflow will remember it.',
    saved_done: 'Saved', open_site: 'Open a site','''),
    ('''    screen_page: 'الشاشة', screen_nothing: 'لا يوجد شيء مفتوح على شاشة Teachflow الخاصة. تظهر هنا البرامج التي يشغّلها Teachflow.',''',
     '''    screen_page: 'الشاشة', screen_nothing: 'لا يوجد شيء مفتوح على شاشة Teachflow الخاصة. تظهر هنا البرامج التي يشغّلها Teachflow.',
    screen_hint: 'شاشة Teachflow الخاصة. يمكنك النقر والكتابة هنا عندما لا يعمل عليها Teachflow.',
    signed_in_to: 'تم الدخول', sign_in_failed_short: 'لم يُسجَّل الدخول', signin_need_fields: 'أدخل اسم المستخدم وكلمة المرور.',
    signin_type_hint: 'لا توجد بيانات دخول محفوظة لهذا الموقع. اكتبها مرة واحدة وسيتذكرها Teachflow.',
    saved_done: 'تم الحفظ', open_site: 'فتح موقع','''),
])

C = 'crates/teachflow-app/ui/styles.css'
apply(C, [
    ('''@media (max-width: 1080px) {''', '''/* The computer itself and signing in */
.pick.scope svg { width: 15px; height: 15px; }
.pick.scope.on { color: var(--amber); }
.pick.scope.on svg { stroke: var(--amber); }
.card.computer { border-color: #3d4a58; }
.card.signin { border-color: #4a5a45; }
.card.signin .ways { margin-top: 8px; display: grid; gap: 2px; }
.card.signin .way { display: flex; align-items: center; gap: 8px; padding: 3px 0; color: var(--text); font-size: 13.5px; }
.card.signin .way > span { flex: 1; }
.card.signin .way select { max-width: 60%; font-size: 13px; padding: 2px 6px; }
.card.signin input[type="radio"], .card input[type="checkbox"], dialog input[type="checkbox"] { accent-color: var(--bright); width: 15px; height: 15px; flex: none; }
.fields { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 8px; margin: 6px 0 2px 23px; }
.fields input { min-width: 0; font-size: 13.5px; }
.fields.stack { grid-template-columns: 1fr; margin: 8px 0 0; }
.card.signin .check, dialog label.check { display: flex; align-items: center; gap: 8px; color: var(--soft); font-size: 13px; margin: 4px 0 0 23px; }
dialog label.check { margin: 10px 0 0; }
.card .safe { display: flex; gap: 7px; align-items: flex-start; margin-top: 10px; color: var(--muted); font-size: 12.5px; white-space: normal; }
.card .safe svg { width: 14px; height: 14px; flex: none; margin-top: 2px; stroke: var(--green); }
.facts { margin: 8px 0; border: 1px solid var(--line); border-radius: 8px; overflow: hidden; }
.fact { display: flex; gap: 12px; padding: 5px 10px; font-size: 13px; }
.fact + .fact { border-top: 1px solid var(--line); }
.fact > span { color: var(--muted); width: 92px; flex: none; }
.fact bdi, .fact b { font-weight: 400; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.fact b { color: var(--soft); }
.card .warn, p.warn, #notice .warn { color: var(--amber); }
p.note.good, #notice .good { color: var(--green); }
#signedInBtn { width: auto; padding: 3px 10px; border-radius: 12px; background: var(--bright); color: #141414; font-size: 12.5px; white-space: nowrap; }
#signedInBtn:hover { background: #fff; }
#notice { flex-wrap: wrap; }
#notice .icon { width: 24px; height: 24px; }
#stage .shot, img.shot { display: block; width: 100%; border: 1px solid var(--line); border-radius: 6px; background: #fff; margin: 4px 0 8px; }
#screenPage { padding: 0; }
#screenPage .void { padding-top: 90px; }
#startPage h3 { font-size: 13px; font-weight: 600; margin: 22px 0 6px; color: var(--soft); }
.inline { display: flex; gap: 8px; align-items: center; }
.inline input { flex: 1; min-width: 0; font-size: 13.5px; }
.segmented { display: inline-flex; border: 1px solid var(--line); border-radius: 8px; overflow: hidden; margin-top: 8px; }
.segmented button { padding: 5px 14px; color: var(--soft); font-size: 13px; }
.segmented button + button { border-inline-start: 1px solid var(--line); }
.segmented button.on { background: var(--hover); color: var(--bright); }
.saved { border: 1px solid var(--line); border-radius: 8px; margin-top: 8px; overflow: hidden; }
.saved > p { padding: 9px 12px; }
.saved-row { display: flex; align-items: center; gap: 10px; padding: 8px 12px; font-size: 13.5px; }
.saved-row + .saved-row { border-top: 1px solid var(--line); }
.saved-row > div:first-child { flex: 1; min-width: 0; display: flex; flex-direction: column; }
.saved-row small { color: var(--muted); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
details.add { margin-top: 10px; }
details.add summary { cursor: pointer; color: var(--soft); font-size: 13px; }
details.add[open] summary { color: var(--bright); }

@media (max-width: 1080px) {'''),
])

H = 'crates/teachflow-app/ui/index.html'
apply(H, [
    ('''          <button type="button" class="icon" id="signedInBtn" class="btn small" data-t="signed_in_here" hidden></button>''',
     '''          <button type="button" id="signedInBtn" data-t="signed_in_here" hidden></button>'''),
])

A = 'crates/teachflow-app/ui/app.js'
apply(A, [
    ('''const CROSS = 'M4 4l8 8M12 4l-8 8';
const PLUS = 'M8 3v10M3 8h10';''', '''const CROSS = 'M4 4l8 8M12 4l-8 8';
const PLUS = 'M8 3v10M3 8h10';
const SHIELD = 'M8 1.8l5 2v4.2c0 3-2 5-5 6.2-3-1.2-5-3.2-5-6.2V3.8z';'''),
    ('''function signInsDialog(adding) {
  const dialog = $('settingsDialog');''', '''function signInsDialog(adding) {
  const dialog = $('settingsDialog');
  dialog.dataset.page = 'signins';'''),
    ('''function settingsDialog() {
  const dialog = $('settingsDialog');''', '''function settingsDialog() {
  const dialog = $('settingsDialog');
  dialog.dataset.page = 'settings';'''),
    ('''  const dismiss = () => attempt(() => api('/api/notice', undefined, 'DELETE'));''', '''  const dismiss = () => attempt(async () => { S.notice = null; drawNotice(); await api('/api/notice', undefined, 'DELETE'); });'''),
])
print('ok')
