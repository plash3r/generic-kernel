# Фактические проверки — 2026-09-21

| Проверка | Результат |
|---|---|
| Компилятор | rustc 1.89.0-nightly, nightly-2025-06-01 |
| cargo fmt --all -- --check | PASS |
| cargo test --locked -p kernel-core | PASS: 5 тестов |
| Release kernel, x86_64-unknown-none, smoke и normal | PASS, без предупреждений |
| Создание smoke и normal UEFI images | PASS |
| Синтаксис scripts/build.sh и scripts/run.py | PASS |
| Запуск QEMU smoke | НЕ ВЫПОЛНЕН: QEMU не установлен |
| Проверка на реальном оборудовании | НЕ ВЫПОЛНЕНА |
| GitHub Actions | Подготовлен workflow; запуск не выполнялся |

Сборка образа не доказывает успешную загрузку. Самопроверки RAM и int3 написаны
и скомпилированы, но их выполнение ещё не наблюдалось. Первый обязательный шаг
после получения проекта — `python3 scripts/run.py --smoke` в Linux/WSL2 с QEMU и OVMF.
В первоначальном ZIP готовый образ находится в build/. После клонирования Git
образ нужно собрать: `bash scripts/build.sh smoke`.

Журналы: evidence/build.txt, evidence/qemu.txt, evidence/elf.txt.
SHA-256 образов и обычного ELF находятся в build/SHA256SUMS первоначального ZIP;
собранные файлы не включены в Git.

В этом окружении системная установка QEMU/OVMF завершилась ошибками прав доступа.
Снижение ограничений или обход контроля доступа не выполнялись.

## Переименование в Generic

Обычный и smoke-образы повторно собраны после переименования; журнал:
`evidence/rename-build.txt`. Исходный `evidence/build.txt` оставлен как исторический
журнал: в нём встречается прежнее рабочее имя Iron.

## 2026-12-12 — статический Linux ELF x86_64

Тестовая программа `tests/userspace/linux.S` собирается без libc и заголовков
Generic. Clang и LLD 19.1.7 дали SHA-256
`39512793534b6714febae8ef78153104b3dfe2f1ddd505401fb050bb0a6deb8e`.
QEMU 10.0.13, qemu64, 256 МиБ, один процессор.

```bash
bash scripts/build.sh smoke
status=0
build/userspace/smoke/linux-probe || status=$?
test "$status" = 42
sha256sum build/userspace/smoke/linux-probe
python3 scripts/run.py --smoke
bash scripts/build-iso.sh smoke
python3 scripts/run.py --smoke --iso
python3 scripts/run.py --smoke --iso --bios
GENERIC_GUI=off bash scripts/build.sh normal
python3 scripts/run.py --shell-smoke
```

На Linux и в Generic программа проверила выравнивание стека, argv,
AT_PAGESZ, совпадение PID и TID основного потока, EBADF и длину записи.
Она вывела `LINUX ABI: static ELF write verified` и завершилась с кодом 42.
Родитель в Generic проверил статус через SYS_WAIT и отдельно проверил
ENOSYS. На хосте неизвестный вызов с номером −1 вернул EPERM.

## 2026-12-12 — Alpine BusyBox

Команда `bash tests/busybox_smoke.sh` проверяет SHA-256 пакета Alpine 3.22
и исполняемого файла busybox-static 1.37.0-r21 для x86_64. Для автономной
проверки задайте `GENERIC_BUSYBOX_ELF` с путём к тому же файлу. SHA-256 ELF
`f4da89750171ad460aba91b10594106f729ac0ea168de6f63ef9a2f47948a063`.

В QEMU 10.0.13 (qemu64, 256 МиБ, один CPU) родитель Generic запускает три
процесса и проверяет код 0 через SYS_WAIT. Команда echo печатает маркер,
cat читает четыре байта из файла, созданного родителем, а sh -c выполняет
`test -f /tmp/uapi-probe && echo GENERIC BUSYBOX: shell $PATH`.
Сценарий сверяет строки вывода в `build/busybox.log`. Сборка без переменной
окружения и без этого сценария не загружает и не включает BusyBox.

## 2026-12-12 — конвейер Linux ABI

В тесте `bash tests/busybox_smoke.sh` четвёртый запуск BusyBox 1.37.0-r21
выполняет `busybox sh -c 'echo generic | busybox cat'`. Проверяются отдельная
строка `generic`, код выхода 0 и возврат числа процессов, задач и свободной
физической памяти к значениям до запуска теста userspace. Вывод QEMU
сохраняется в `build/busybox.log`.

Обновлённый `tests/userspace/linux.S` дополнительно проверяет передачу байта
через канал, EOF после выхода дочернего процесса, статус 37 в формате wait4
и ECHILD при повторном ожидании. На Linux и Generic программа вернула 42.
SHA-256 проверенного ELF
`5c91239bd544ce45ab35c9d1beeafed5d5738ca69de9b0084e8567625236a8f7`.

## 2026-12-12 — динамический ELF и musl

Сценарий `bash tests/musl_smoke.sh` проверяет SHA-256 пакета Alpine 3.22
musl 1.2.5-r13 и его интерпретатора x86_64. Он собирает Linux PIE с
`PT_INTERP=/lib/ld-musl-x86_64.so.1` и зависимостью
`DT_NEEDED=libc.musl-x86_64.so.1`. Для автономного теста можно передать
тот же интерпретатор через `GENERIC_MUSL_ELF`.

На Linux и в QEMU программа вызывает `__libc_start_main`, проверяет
TLS через `errno` и получает EFAULT, когда `read` пытается записать данные
в страницу RELRO. Затем она читает тот же байт в доступный буфер, печатает
маркер и завершает работу с кодом 43. В QEMU Generic проверяет код через
SYS_WAIT. Лог сохраняется в `build/musl.log`. SHA-256 тестового PIE,
собранного Clang и LLD 19.1.7 —
`0e9105cae2daab7f6b542f0d5d3631856dec2d66e65d4d47c442efc0b8f759ee`.
