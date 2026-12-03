# План исключения Bevy из runtime Postal2Rust

**Статус: выполнено 2026-12-03.** Bevy, wgpu и naga удалены из репозитория целиком (крейт `p2view`, `patches/`, Bevy-фронтенд и адаптеры в крейтах);
окно игры — `crates/p2game/src/native/` (winit + glutin + p2gles), фича `window` по умолчанию, `arm-board` = `window` + `handheld`.
Зависимостей в `Cargo.lock` 585 → 277. Плата (S905X3/Mali-G31, 800x480): прогулка p50 22,4 / p95 28,6 мс против 24,4 / 30,1 у сборки с Bevy, памяти ≈200 МБ меньше.
Не перенесены (ушли вместе с Bevy): отладочный оверлей F3, меню разработчика F10, редактор сцены F11, `--tour`, `P2GAME_REAL`, свободная камера.
Ниже — исходный план (проектирование), чек-листы не обновлялись.

Исходный статус: проектирование, не реализация. База анализа: ветка `logic-perf`, commit `dab563d078dc4fa60cab1b86eccbb7d4ab1ab35a`.

## 1. Цель и ограничения

Создать нативный GLES runtime для Linux ARM64 без Bevy и wgpu в графе зависимостей исполняемого файла игры. Сохранить Rust, оригинальный UnrealScript, собственную физику UE2 и совместимость с ресурсами оригинальной игры. Не переписывать игру на C++, не заменять физику на Rapier/Jolt, не вводить новый ECS без измеренной необходимости.

Bevy можно оставить в отдельных desktop viewers и инструментах разработки, а также временно в старом backend для A/B тестирования. Не удалять старый backend до достижения функционального паритета. Не смешивать архитектурную миграцию с изменением игровой механики.

Целевые платформы: Linux aarch64, EGL/OpenGL ES 3.0+, Mesa/Panfrost; x86_64 Linux для разработки и регрессий. README описывает S905X3/Mali-G31, ранее также рассматривался S905X5: записывать фактический CPU/GPU, драйвер и параметры для каждого замера. Цель 30 FPS (33.3 ms/frame) и по возможности 60 FPS (16.7 ms/frame), но не обещать их без измерений.

## 2. Что уже есть и что оставляем

| Компонент | Решение |
|---|---|
| upkg | Оставить: форматы пакетов, текстуры, меши |
| uscript | Оставить: VM, actor IDs, свойства, события, таймеры |
| p2physics / p2collide | Оставить: собственная физика и коллизии UE2 |
| p2nav | Оставить: навигация |
| p2anim/runtime.rs, ragdoll.rs, notify.rs | Оставить: CPU animation runtime; разделить viewer |
| p2sound, p2movie, p2matinee, p2save | Оставить core; исключить необязательные Bevy-адаптеры |
| p2input | Оставить UE2 input semantics, заменить backend mapping |
| p2view | Извлечь renderer-independent scene data, оставить viewer отдельно |
| p2canvas | Оставить Canvas/DrawItem/material evaluation, заменить render adapter |
| p2fx | Оставить simulation/VM/geometry, заменить render adapter |
| p2gles | Оставить GL backend, убрать зависимость от p2view/Bevy |
| p2game | Сохранить game core, добавить нативный frontend |

Bevy здесь не является физическим движком. `p2game/src/window.rs` создаёт App и DefaultPlugins; в GLES режиме RenderApp не создаётся, но ECS, assets, mesh/material и трансформации продолжают использоваться. `p2game/src/gles/{collect,assets,frame,bake}.rs` адаптируют этот мир к GLES. Основной источник истины для игровой логики — VM, а не Bevy.

## 3. Этап 0 — воспроизводимая база производительности

- [ ] (частично: suburbs-3, 4 ракурса, см. docs/perf/2026-12-01-baseline-views.md; важно: ракурс «спиной к старту» упирается в GL-поток, 43 мс, а не в главный) Снять baseline именно на целевой плате: две карты suburbs-3 и estates, фиксированное положение камеры, одинаковое разрешение 800x480, одинаковые настройки и маршрут воспроизведения; отдельные замеры неподвижной сцены, движения, насыщенной динамической сцены, HUD/menu, перехода карты.
- [ ] Собрать `P2_FEATURES="" P2_PROFILE=dist tools/docker/build.sh arm p2game`. Запустить с `P2GAME_GLES=1`. arm-board нужен для legacy Bevy renderer, не GLES; его исключение само по себе не удаляет Bevy.
- [ ] Зафиксировать release/dist, target-cpu (сейчас cortex-a55), Mesa, governor, температуру, vsync, длительность прогрева и измерения. Сравнивать только одинаковые настройки.
- [ ] Записать p50/p95/p99 wall frame time, CPU time, VM/physics/animation, ECS collect, GL draw+swap, main-thread wait, draw calls, RSS/PSS, время загрузки, размер binary. Использовать текущие логи window.rs и gles/frame.rs; добавить недостающие counters без постоянных аллокаций.
- [x] Исправить examples/tick_bench.rs: Linux thread_cpu() сейчас возвращает Instant::now().elapsed(), что не измеряет CPU time. Использовать CLOCK_THREAD_CPUTIME_ID; отдельно сохранять wall time.
- [ ] A/B существующих переключателей: P2GAME_GLES_THREAD=0, P2GAME_SINGLE_THREADED=none (GLES default all), P2GAME_SERIAL_POSE=1, P2GAME_GLES_BEVY_FULL=1, P2GAME_GLES_SCALE=0.5. Последнее меняет качество, использовать только для диагностики GPU bottleneck. Не отключать physics/ragdoll в итоговом режиме.
- [x] Сохранить замеры в docs/perf/ (первый: docs/perf/2026-11-30-crate-split.md) с SHA, platform и командами. Для CPU профиля использовать perf record/report либо существующий sampler, желательно profiling build с теми же оптимизациями.

Критерий: имеется воспроизводимый baseline. README содержит прежние результаты x86/ARM, но это не замена новым измерениям.

## 4. Этап 1 — границы crate и feature flags

Сначала разделить данные и runtime, не менять визуальный результат.

- [x] В p2anim/Cargo.toml сделать Bevy optional (feature `bevy`; математика в `p2anim::space`) (например bevy-viewer); gate rig.rs и связанные viewer-only модули, проверить notify_host/character. Viewer binary требует feature. В p2game подключать p2anim без viewer в native режиме.
- [x] Из p2view/src/scene.rs выделить p2scene (scene, terrain_clip, projectors, deco; p2view реэкспортирует): SceneData, TexData, MatData, geometry, material/lightmap loading и нужные вспомогательные модули. Проверить outdoor/ambient/uvanim/projectors/terrain_clip/zones по реальным зависимостям. Использовать одну совместимую версию glam; сохранить оси, handedness, UU_PER_M и winding.
- [x] p2gles/Cargo.toml: заменить p2view на p2scene, bevy_math на glam там, где допустимо; проверить весь crate, включая standalone viewer.
- [x] p2canvas: разделить canvas/eval/font/natives/shell и Bevy render adapter; p2input не должен автоматически включать bevy для core. (Сделано: feature `bevy` гейтит render.rs, bin'ы и p2input/bevy.)
- [x] p2fx: разделить load/sim/geom/vm/decal/collide и Bevy plugin/render_vm; заменить оставшиеся Bevy math types на glam либо собственные типы, сохранить core semantics. (Сделано: Bevy-часть lib.rs -> plugin.rs, render_vm и FxCollision Resource под feature `bevy`; core на glam.)
- [x] Проверить p2sound и p2movie default-features: p2view сейчас может транзитивно включать Bevy через p2sound. Оставить audio device feature независимым. (p2game уже берёт оба с default-features = false; Bevy через p2sound тянет только p2view.)
- [ ] (сделано: `legacy-bevy` = весь Bevy-фронтенд, `window` — совместимый alias, default не изменился, `cargo check` проходит для headless, default и arm-board; `native-gles` появится вместе с нативным окном, этап 3) p2game: выделить features native-gles и legacy-bevy (старый window сохранить как совместимый alias на время миграции), dev-tools отдельно. native-gles включает GL, window/input, audio, canvas/fx core; legacy включает Bevy adapters. Не включать оба backend через default-features в ARM сборке.
- [x] Сохранить headless mode и примеры, проверить cargo tree -p p2game --no-default-features -e normal,features. По завершении headless graph не должен содержать Bevy. (Проверено: `cargo +stable tree -p p2game --no-default-features -e normal,build` — ни bevy/wgpu/naga/winit/p2view/p2gles; `cargo +stable check` проходит. Nightly 1.85 не собирает rodio 0.22 — нужен stable.)

Критерий: core crates собираются без полного Bevy, legacy frontend работает. Чистый headless запускает тесты VM, collision, physics и animation. Не удалять patches/ до проверки legacy.

## 5. Этап 2 — renderer-independent контракт и кэш ресурсов

- [ ] Определить общие CPU types в p2scene либо небольшом p2render_types: MeshId, MaterialId, TextureId, Transform, Bounds, CameraData, render commands. Не использовать Entity/Handle<Asset> в этих типах.
- [ ] Использовать существующие p2gles::dynamic::{Draw, MeshIn, CanvasDraw, ParticleDraw} и текущий frame protocol из p2game/src/gles/backend.rs, избегать дублирования совместимых типов.
- [ ] Разделить lifetime CPU assets, GPU objects и level assets. Стабильные ID, при переиспользовании — generation; загрузка/удаление ресурсов по событиям, освобождение при смене карты.
- [ ] Заменить Bevy AssetEvent/Assets<Mesh>/Assets<Image> из gles/assets.rs на собственный registry и explicit dirty/update events. Статические mesh/texture upload один раз; dynamic buffers обновлять только при изменениях.
- [ ] Сохранить BC1/BC2/BC3 upload, baked lightmaps, blend/alpha semantics, batching по ячейкам, fog/frustum culling. Не декодировать сжатые текстуры без необходимости; предусмотреть существующий fallback при неподдерживаемом формате.
- [ ] Ввести контракт FrameSnapshot: immutable данные на кадр, владение без копирования больших массивов, reusable vectors/Arc где измерено полезно. GL ресурсы принадлежат только render thread, очередь ограничена существующим одним кадром in flight.

Критерий: тесты на конвертацию mesh/material/texture, одинаковые scene counts и сравнимые кадры legacy bridge и direct backend. Измерить upload bytes/frame и collect time.

## 6. Этап 3 — нативный HUD, ввод и окно

- [x] p2canvas/src/render.rs: вместо создания Bevy Mesh/Material преобразовывать DrawItem в GLES canvas batches (p2canvas::batch::Batcher; p2game/src/gles/hud.rs, A/B `P2GAME_GLES_HUD_BEVY=1`), используя p2gles/src/dynamic/canvas.rs. Сохранить порядок рисования, UV, clipping, bitmap fonts, размеры Canvas, alpha/blend, animated materials и color grading.
- [ ] Перенести p2game/src/ui.rs и frontend.rs на общий UI state/adapter, не переписывая оригинальные скриптовые меню.
- [ ] p2input/src/bevy_map.rs: добавить winit mapping с сохранением User.ini bindings, key edges, text input, mouse relative motion, focus/reset, gamepad (использовать существующую библиотеку напрямую при необходимости).
- [ ] Окно: winit 0.30 + glutin 0.32 + glow 0.17, уже используемые проектом. Нативный event loop и создание EGL/GLES surface; resize, fullscreen, cursor lock, focus, vsync, exit и cleanup.
- [ ] Разделить settings.rs, window_memory.rs, cursor.rs на core и backend adapters. Сохранить видео/аудио настройки и конфигурацию оригинальной игры.
- [ ] cinema_view.rs: вывод видео и камеры через нативные texture updates; сохранить синхронизацию с audio. Screenshot — существующий readback + png, без Bevy Screenshot entity.
- [ ] Отделить debug.rs/devmenu.rs/pilot.rs/tour.rs и инструменты тестирования: debug-only features или нативные диагностические аналоги. Не потерять scripted smoke/test automation.

Критерий: нативное окно показывает меню, HUD, кат-сцены; ввод и настройки работают. Скриншотный тест меню/игрового HUD.

## 7. Этап 4 — RenderWorld без ECS

- [ ] Добавить native RenderWorld, индексированный ObjId с отдельными render IDs; структуры для dynamic mesh, camera, lights, visibility, attachment, skeleton. VM остаётся владельцем игрового состояния.
- [ ] Из window.rs (load_scene, classify_baked, merge_statics, bake_world) и gles/bake.rs выделить общий pipeline: загрузка SceneData, затем после двух script ticks объединение подходящих статических объектов. Сохранить day/group logic и обработку удаления/скрытия.
- [ ] Перенести p2game/src/dynmesh.rs и window.rs::sync_transforms на native registry. В первой версии использовать проверенное polling/snapshot сравнение; затем при необходимости перейти на dirty queue.
- [ ] Dirty tracking: проследить все пути записи свойств VM (включая nested mutation, native writes, spawn/destroy, attach, travel/load); отслеживать Location/Rotation/Scale/Visibility/Mesh и другие реально используемые свойства. Reuse механизмы p2physics/uscript, где семантика подходит. Сначала режим сравнения со старым polling; ноль расхождений на регрессиях, только потом отключать polling.
- [ ] Вычислять world transforms из glam только для изменённых объектов и потомков; сохранить dependency order, relative transforms и зоны видимости. Не вводить второй глобальный ECS.
- [ ] Перенести camera/fog/sky/lights из gles/collect.rs, p2view/outdoor.rs и zone_fog.rs на нативные structs. Сохранить несколько проходов и render layers.
- [ ] Заменить gles/collect.rs на прямую сборку FrameSnapshot из RenderWorld; cull перед добавлением draw commands. Сохранять кэшированные списки static/dynamic, не пересоздавать без причины.

Критерий: статические и динамические сцены совпадают с текущим GLES, перемещения и смены уровня корректны; отсутствуют Bevy entities/queries в новом пути. Замерить transform/collect time отдельно.

## 8. Этап 5 — skeletal rendering и FX

- [ ] p2anim/src/rig.rs и p2game/src/rigs.rs: выделить загрузку rig sections, inverse bind matrices, materials, skeleton cache и joint pose buffers из Bevy adapter.
- [ ] Подключить AnimInstance напрямую к native RenderWorld; передавать существующие skin matrices в GLES. Сохранить visible-only posing, partial attachment chains, animation notifies, root motion и ragdoll semantics.
- [ ] Сохранять единый palette upload на скелет для всех sections; проверять соответствие индексов костей, bind pose, attachment transforms и visibility.
- [ ] p2fx/src/render_vm.rs: брать существующие FxFrameQueue snapshots, выполнять geom batching непосредственно в GLES. Сохранить camera-dependent billboards, blend modes, decals, ordering и lifetime. Переиспользовать динамические буферы.
- [ ] Не менять шаг симуляции и частоту игровых событий в ходе миграции. LOD/лимиты визуальных эффектов — отдельная опциональная задача после паритета.

Критерий: анимации, attachments, ragdoll, частицы и декали визуально и функционально соответствуют legacy GLES. Проверить нагрузку crowded scenes и memory churn.

## 9. Этап 6 — игровой цикл без Bevy App

- [ ] Выделить из p2game/src/window.rs frontend state, Sim и lifecycle в обычные Rust structs. Оставить существующий Game::tick из boot.rs как источник игровой семантики.
- [ ] Перенести порядок систем из window.rs: First/PreUpdate, chained Update, PostUpdate, Last. Для каждой системы записать входы, выходы, зависимости и условия запуска, включая deferred commands. Не переносить только центральную цепочку, забыв системы других plugins.
- [ ] В native frontend выполнить этапы напрямую: events/input → level load/travel handling → game.tick(dt) → save/load requests → script UI → dynamic actors/rig sync → cameras/pose/FX → build frame → submit/present. Точный порядок сохранить по результатам inventory, а не считать этот список спецификацией существующей семантики.
- [ ] Сохранить текущий clamp dt до 0.2, паузу, travel acceptance и загрузочные переходы. Не вводить фиксированные 30 Hz без отдельных тестов: текущий window tick использует variable dt.
- [ ] Сохранить отдельный GL thread, bounded queue и режим single-thread A/B. Для тяжёлой независимой работы оставить ограниченный worker pool (rayon или существующий equivalent), не распараллеливать VM без необходимости.
- [ ] Ввести измеряемые stage counters и frame timing. Убрать DefaultPlugins, Bevy schedules, Transform propagation, asset bookkeeping только из нового frontend.

Критерий: native frontend запускает game без Bevy App; headless и legacy остаются контрольными путями. Полный regression suite и сравнение gameplay snapshots.

## 10. Этап 7 — сборка и удаление зависимостей из ARM runtime

- [ ] Сделать native-gles отдельной поддерживаемой сборкой в tools/docker/build.sh: передавать --no-default-features --features native-gles. Сейчас P2_FEATURES управляет только добавочными features, поэтому нужен явный режим no-default-features.
- [ ] Пример целевой команды после реализации:
  `cargo build -p p2game --no-default-features --features native-gles --profile dist --target aarch64-unknown-linux-gnu`
- [ ] Проверить cargo tree -p p2game --no-default-features --features native-gles --target aarch64-unknown-linux-gnu -e normal,build,features: нет bevy*, wgpu*, naga и ненужных графических adapters. Учитывать, что Cargo.lock может всё ещё содержать legacy workspace packages; это не ошибка само по себе.
- [ ] Проверить ELF, shared libs, RSS/PSS, размер и загрузку на реальной плате. Обновить README и release packaging. Добавить CI для headless, native-gles и legacy-bevy.
- [ ] patches/ сохранить для legacy, пока он поддерживается. Удалять только отдельным решением после функционального паритета, не в рамках первого шага.

Критерий: ARM game binary запускается без Bevy/wgpu dependencies; legacy может оставаться в workspace.

## 11. Проверки после каждого этапа

- [ ] cargo check/test для затронутых crates и headless core; cargo check native/legacy feature matrices.
- [ ] Использовать существующие tests в p2collide, p2physics, uscript, p2nav и примеры tick_bench, save_roundtrip, route_probe, intro_probe, errand_probe, travel_probe.
- [ ] Прогнать существующий smoke/headless и windowed smoke (см. README и --help), сравнить меню, загрузку, intro, управление, HUD, переходы уровня, сохранение/загрузку, звук и скриптовые события.
- [ ] Сравнение состояния VM через одинаковое число ticks с baseline, исключая допустимые nondeterministic wall-clock поля. Измерить p95 кадра на ARM, не только средний FPS.
- [ ] Проверить GLES screenshot parity на x86 и на реальной ARM плате; документировать допустимые различия. Отдельно проверять memory leaks после нескольких level travels.
- [ ] Каждый этап — небольшой обратимый commit/PR. Не принимать необъяснённые регрессии. Если оптимизация не даёт ожидаемого результата, записать измерения и оставить решение на основании фактов.

## 12. Порядок выполнения и Definition of Done

Первый практический PR: baseline + исправление Linux CPU timer + разделение p2anim core/viewer; затем p2scene/p2gles dependency split. Далее native resources, canvas/input/window, RenderWorld, skeletal/FX, game loop. Часть работ можно вести параллельно, но интерфейсы и тесты должны быть общими.

Готово, когда native-gles собирается и запускается на ARM64 без Bevy/wgpu в графе runtime/build dependencies, проходит функциональные регрессии, сохраняет оригинальные игровые механики и демонстрирует измеренное улучшение либо документированные результаты относительно GLES baseline. Удаление Bevy из рабочего frontend — цель; конкретный прирост FPS определяется измерениями, а не языком реализации.

Не обещать ускорение от одного удаления библиотек из Cargo.toml: отключённый RenderApp уже не работает. Основные кандидаты на выигрыш CPU — лишние runtime representations, преобразования assets, обходы ECS, transforms и frame scheduling. Если после этого ограничивает VM, профилировать отдельно uscript (dispatch, allocation, property/native calls), не переписывая его заранее.
