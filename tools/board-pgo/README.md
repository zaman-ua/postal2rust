# PGO по профилю с платы

Профиль снимается самой игрой на плате (инструментированная сборка), поэтому подходит к aarch64 один в один.
Пути в скриптах — как на ПК и плате владельца; `view.sh`, `pilotq.sh`, `fight.sh` лежат в каталоге игры на плате и
работают с копией данных пользователя (`/tmp/p2run`).

1. `docker run --rm -e MODE=gen -v $PWD:/w p2-arm-builder /w/build-p2rust-bpgo.sh` (из каталога над репозиторием; ≈20 мин, ≈16 ГБ памяти).
2. Бинарник `p2rust-target-bpgo-gen/.../dist/p2game` → на плату как `p2g-pgogen`, рядом `p2g-wrap`; запустить `pgogen.sh`
   (два сохранения, прогулка, драка, ≈8 мин). Профили появятся в `/tmp/p2pgo`.
3. На ПК: `llvm-profdata merge -o ../bpgo-<дата>.profdata *.profraw` (`llvm-profdata` из `.rustup-home`).
4. `docker run --rm -e MODE=use -e PROF=/w/bpgo-<дата>.profdata -v $PWD:/w p2-arm-builder /w/build-p2rust-bpgo.sh`.
5. На плате удалить `p2g-*`, `/tmp/p2pgo`.

Профиль устаревает вместе с кодом: изменённые функции собираются без него (молча), остальные — с ним.
После заметных изменений горячих мест профиль снять заново.
