<p align="center"><img src="assets/banner.svg" alt="Smart Launcher V3 для ComfyUI" width="800"></p>

# Smart Launcher V3 для ComfyUI

<p>
  <img src="https://img.shields.io/badge/Windows-x64-94d5ad" alt="Windows x64">
  <img src="https://img.shields.io/badge/ComfyUI-launcher-94d5ad" alt="ComfyUI launcher">
  <a href="https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/latest"><img src="https://img.shields.io/github/v/release/OsanRey/SmartLauncher-ComfyUI-V3?color=94d5ad&amp;label=download" alt="Последний релиз"></a>
</p>

Установка, запуск и обновление ComfyUI, диагностика окружения и фоновая загрузка моделей в одном окне.

[Скачать для Windows](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/latest/download/SmartLauncher3.exe) · [Что нового](CHANGELOG.md) · [Сообщить об ошибке](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/issues)

## Возможности

- **Установка ComfyUI.** Мастер для чистой установки с профилем CPU или NVIDIA CUDA. Можно подключить существующий Git checkout с собственным `venv`. При необходимости лаунчер предложит загрузить проверенные Git и CPython.
- **Запуск и остановка.** Лаунчер проверяет готовность API и фронтенда, открывает ComfyUI в браузере и показывает вывод сервера в консоли. В настройках можно изменить порт и включить доступ по LAN.
- **Обновление и восстановление.** Сравнение установленной и доступной ревизий перед подтверждением. При сбое обслуживания предусмотрено восстановление Git-ревизии и окружения. Ремонт зависимостей доступен отдельной командой.
- **Официальный ComfyUI Manager.** Его можно выбрать в мастере установки либо подключить позже из раздела «Система». Нодами управляет Manager.
- **Загрузка моделей.** Поддерживаются Civitai, Hugging Face и прямые ссылки. Можно выбрать файл, категорию и папку. Очередь продолжается в фоне и восстанавливается после перезапуска лаунчера.
- **Профили и диагностика.** Настройки и история экземпляра хранятся рядом с EXE в `.smart-launcher-v3`. Токены для закрытых моделей защищает Windows DPAPI.

## Системные требования

| Компонент | Требования |
| --- | --- |
| ОС | Windows x64. Практическая приёмка выполнена на Windows 11 x64. |
| Хранилище | Доступный для записи каталог. Оставьте место для ComfyUI, Python-окружения, моделей и временной копии окружения при обновлении. |
| CPU / NVIDIA CUDA | Для CPU дискретная видеокарта не требуется. Для выбранного CUDA-профиля нужен совместимый драйвер NVIDIA. Проверенный профиль использует CUDA 13.0. |
| Git и Python | Для открытия лаунчера достаточно EXE. Для установки нужны Git и совместимый 64-битный CPython. Лаунчер предложит подготовить отсутствующие компоненты. |
| Сеть | Для обычной установки нужен доступ к GitHub, PyTorch и источникам Python-пакетов. Для моделей нужен доступ к выбранному сервису. |

Требования к памяти, VRAM и объёму диска зависят от моделей, workflows и расширений ComfyUI.

## Установка

1. Скачайте **[SmartLauncher3.exe](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/latest/download/SmartLauncher3.exe)** и проверьте его SHA-256 по манифесту на странице релиза.
2. Поместите EXE в отдельную папку с правом записи и запустите его. Для новой установки можно использовать папку EXE или выбрать пустой каталог через **Обзор…**.
3. Нажмите **Установить**, выберите CPU или NVIDIA CUDA, проверьте конфигурацию и подтвердите установку. Для подключения существующей среды укажите корень Git checkout с `main.py` и `venv`, затем нажмите **Подключить**.
4. Нажмите **Запустить**, дождитесь готовности и выберите **Открыть ComfyUI**. Кнопка **Остановить** завершает сервер.

Путь к профилю определяется расположением EXE. Для переноса настроек вместе с лаунчером скопируйте соседнюю папку `.smart-launcher-v3`. При смене учётной записи Windows или компьютера токены может потребоваться ввести заново.

## Обновление

**Smart Launcher.** Закройте лаунчер, скачайте новый EXE, сверьте контрольную сумму и замените файл в той же папке. Оставьте рядом папку профиля.

**ComfyUI.** Остановите сервер и нажмите **Проверить обновления**. Сравните установленную и доступную ревизии в окне обновления и подтвердите переход. При совпадении ревизий лаунчер пропускает установку зависимостей. Для установки и обслуживания можно выбрать другой источник Python-пакетов на одну операцию, включая локальный комплект wheels с `SHA256SUMS`. После прерванного обновления откройте **Система**, просмотрите диагностику и при необходимости подтвердите восстановление.

## Целостность и подпись v3.0.0

SHA-256 `SmartLauncher3.exe`:

```text
d83516c384858b166b245c9c9f984c6584018abe366f84dfb0fb36216c176fd7
```

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath .\SmartLauncher3.exe
Get-AuthenticodeSignature -LiteralPath .\SmartLauncher3.exe | Select-Object Status, SignerCertificate
```

Для этого выпуска сертификат подписи кода не использован. Windows возвращает `NotSigned`, сертификат подписанта отсутствует. SHA-256 позволяет проверить, что скачанный файл совпадает с файлом из выпуска.

[Релиз v3.0.0](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/tag/v3.0.0) · [SHA256SUMS](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/download/v3.0.0/SHA256SUMS) · [Манифест происхождения](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/download/v3.0.0/build-provenance.json)

## Обратная связь

В [сообщении об ошибке](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/issues) укажите версии Windows, лаунчера и ComfyUI, шаги воспроизведения и относящийся к ошибке фрагмент журнала. Перед отправкой удалите токены и личные данные.

<details>
<summary>Сборка из исходников</summary>

На Windows x64 установите Rust с целью `x86_64-pc-windows-msvc` и Visual Studio Build Tools с C++ и Windows SDK. Для выпуска использован Rust MSVC 1.100.1. Откройте **Developer PowerShell for Visual Studio** с доступным `rc.exe` и выполните из корня репозитория:

```powershell
git checkout v3.0.0
Set-Location source_v3
.\build.ps1
```

Скрипт собирает пакет `smart-launcher` с `Cargo.lock` в профиле release. Результат появится в `release_v3/SmartLauncher3.exe` и `release_v3/Font-Licenses.txt` в корне репозитория. Приложение использует программный рендерер Slint и статически связанный C runtime.

В исходниках шрифты Onest и JetBrains Mono сопровождаются текстами SIL Open Font License. В поставке EXE эти тексты доступны отдельным файлом [Font-Licenses.txt](https://github.com/OsanRey/SmartLauncher-ComfyUI-V3/releases/download/v3.0.0/Font-Licenses.txt).

</details>

Smart Launcher — независимый проект для ComfyUI. ComfyUI, PyTorch, Manager и сторонние ноды распространяются на собственных условиях.
