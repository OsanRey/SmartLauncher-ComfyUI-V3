param([Parameter(Mandatory)][string]$Executable, [Parameter(Mandatory)][string]$TestRoot)
$ErrorActionPreference = 'Stop'
$helpers = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot 'revision.ps1')
. ([scriptblock]::Create($helpers.Substring(0,$helpers.IndexOf('$first=$null;')).Replace('param([string]$Executable, [string]$TestRoot)','')))
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Stage8Window {
    [StructLayout(LayoutKind.Sequential)] public struct Bounds { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window,out Bounds bounds);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window,IntPtr graphics,uint flags);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr window,IntPtr after,int x,int y,int width,int height,uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint data,IntPtr extra);
}
'@
function Element($label, $type) {
    @(Nodes $proc | Where-Object {
        $_.Current.Name -eq $label -and (!$type -or $_.Current.ControlType.ProgrammaticName -eq "ControlType.$type")
    })[0]
}
function Field($label) {
    Until { $null -ne (Element $label 'Edit') } 6
    (Element $label 'Edit').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
}
function Dialog($title) {
    $filter = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$proc.Id)
    @([Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$filter) |
        Where-Object {$_.Current.Name -eq $title})[0]
}
function Close-Dialog($title) {
    (Dialog $title).GetCurrentPattern([Windows.Automation.WindowPattern]::Pattern).Close()
    Until {$null -eq (Dialog $title)} 8
}
function Screenshot($name) {
    Start-Sleep -Milliseconds 300
    $bounds = [Stage8Window+Bounds]::new()
    if (![Stage8Window]::GetWindowRect($proc.MainWindowHandle,[ref]$bounds)) { throw 'Cannot read window bounds' }
    $bitmap = [Drawing.Bitmap]::new($bounds.Right-$bounds.Left,$bounds.Bottom-$bounds.Top)
    try {
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $dc = $graphics.GetHdc()
            try { if (![Stage8Window]::PrintWindow($proc.MainWindowHandle,$dc,2)) { throw 'Cannot capture window' } }
            finally { $graphics.ReleaseHdc($dc) }
        } finally { $graphics.Dispose() }
        $bitmap.Save((Join-Path $base "$name.png"),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $bitmap.Dispose() }
}
function Config($file) {
    $path = Join-Path $one ".smart-launcher-v3/$file.json"
    if (Test-Path -LiteralPath $path) { Get-Content -Raw -LiteralPath $path | ConvertFrom-Json }
}
function Add-Model($name) {
    (Field 'Ссылка на модель').SetValue("http://127.0.0.1:$port/$name")
    Click $proc 'Проверить ссылку'
    Click $proc 'В очередь'
}
function Drag-Divider {
    [void][Stage8Window]::SetForegroundWindow($proc.MainWindowHandle)
    $terminal = (Element 'Консоль процессов' 'Edit').Current.BoundingRectangle
    $dpi = [Stage8Window]::GetDpiForWindow($proc.MainWindowHandle) / 96.0
    $x = [int]($terminal.Left - 15 * $dpi)
    $y = [int]($terminal.Top + $terminal.Height / 2)
    $previous = [Stage8Window+Point]::new()
    [void][Stage8Window]::GetCursorPos([ref]$previous)
    $before = (Config ui-settings).overview_width
    [void][Stage8Window]::SetCursorPos($x,$y)
    Start-Sleep -Milliseconds 150
    [Stage8Window]::mouse_event(2,0,0,0,[IntPtr]::Zero)
    try {
        foreach ($step in @(10,20,30,40)) {
            [void][Stage8Window]::SetCursorPos(($x + [int]($step * $dpi)), $y)
            Start-Sleep -Milliseconds 60
        }
    } finally {
        [Stage8Window]::mouse_event(4,0,0,0,[IntPtr]::Zero)
        [void][Stage8Window]::SetCursorPos($previous.X,$previous.Y)
    }
    Until { (Config ui-settings).overview_width -gt $before + 20 } 5
}
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$proc = $null
$previousForeground = [Stage8Window]::GetForegroundWindow()
$clipboardAvailable = $true
try { $original = [Windows.Forms.Clipboard]::GetDataObject() }
catch {
    $clipboardAvailable = $false
    Write-Output 'SKIP clipboard unavailable to the test process'
}
try {
    Git $origin @('init','-b','main')
    [IO.Directory]::CreateDirectory((Join-Path $origin 'comfy')) | Out-Null
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),'')
    @'
import pathlib, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

print("INFO: Stage 8 GUI fixture", flush=True)
print("WARNING: long line " + "abcdefghijklmnopqrstuvwxyz" * 10, flush=True)
print("ERROR: diagnostic for console colors", flush=True)
for position in range(50):
    print(f"Fixture console line {position:02}", flush=True)

class Handler(BaseHTTPRequestHandler):
    def do_HEAD(self):
        self.respond(False)
    def do_GET(self):
        self.respond(True)
    def respond(self, write):
        if self.path == "/system_stats":
            contents = b'{"system": {}, "devices": []}'
        elif self.path == "/":
            contents = b'<div id="vue-app"></div><script></script>'
        elif self.path == "/slow.bin":
            contents = b'x' * 262144
        else:
            contents = b'abc123'
        self.send_response(200)
        self.send_header("Content-Length", str(len(contents)))
        self.end_headers()
        if write and self.path == "/slow.bin":
            self.wfile.write(contents[:131072])
            self.wfile.flush()
            while not pathlib.Path("finish-download").exists():
                time.sleep(0.1)
            self.wfile.write(contents[131072:])
        elif write:
            self.wfile.write(contents)

port = int(sys.argv[sys.argv.index("--port") + 1])
ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
'@ | Set-Content -Encoding utf8 -LiteralPath (Join-Path $origin 'main.py')
    Git $origin @('add','requirements.txt','main.py')
    Git $origin @('commit','-m','Stage 8 isolated GUI fixture')
    Git $origin @('tag','v0.0.1')
    & python -I -m venv (Join-Path $origin 'venv')
    if ($LASTEXITCODE) { throw 'Fixture venv creation failed' }
    foreach ($module in @('torch','torchvision','comfyui_frontend_package')) {
        '__version__ = "fixture"' | Set-Content -LiteralPath (Join-Path $origin "venv/Lib/site-packages/$module.py")
    }
    SetProfile $one $origin $port
    $config = Config settings
    $config | Add-Member -NotePropertyName auto_check -NotePropertyValue $false
    $config | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $one '.smart-launcher-v3/settings.json') -Encoding utf8
    $proc = Open $one
    [void][Stage8Window]::SetForegroundWindow($proc.MainWindowHandle)
    Click $proc 'Свернуть навигацию'
    Until { (Config ui-settings).compact_navigation } 5
    Click $proc 'Система'
    Until { $null -ne (Element 'Подробности' 'Button') } 10
    Screenshot 'system'
    Click $proc 'Версия ComfyUI…'
    Until { $null -ne (Dialog 'Версия ComfyUI') } 8
    Close-Dialog 'Версия ComfyUI'
    Click $proc 'Настройки'
    (Field 'Порт HTTP').SetValue('0')
    Until { $null -ne (Element 'Порт должен быть от 1 до 65535') } 5
    if ((Config settings).port -ne $port) { throw 'Invalid port persisted' }
    (Field 'Порт HTTP').SetValue("$port")
    (Field 'Дополнительные аргументы').SetValue('--preview-method "test argument"')
    Until { (Config settings).protected_args.Count -gt 0 -and
        -not ((Get-Content -Raw (Join-Path $one '.smart-launcher-v3/settings.json')).Contains('test argument')) } 6
    Screenshot 'settings'
    Click $proc 'API-токены…'
    Until { $null -ne (Dialog 'API-токены') } 8
    $tokens = (Dialog 'API-токены').FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
    if (@($tokens | Where-Object {$_.Current.IsPassword}).Count -ne 2) { throw 'Token fields were not masked' }
    Close-Dialog 'API-токены'
    Click $proc 'Обзор'
    if ($clipboardAvailable) {
        Click $proc 'Копировать локальный адрес'
        Until { [Windows.Forms.Clipboard]::GetText() -eq "http://127.0.0.1:$port" } 5
    }
    Click $proc 'Запустить'
    Until { $null -ne (Element 'Открыть ComfyUI' 'Button') } 22
    Until { (Field 'Консоль процессов').Current.Value -match 'WARNING: long line' -and (Field 'Консоль процессов').Current.Value -match '\[Лаунчер' } 7
    Click $proc 'Развернуть консоль'
    Click $proc 'Восстановить размер консоли'
    Click $proc 'Развернуть навигацию'
    Start-Sleep -Milliseconds 250
    Drag-Divider
    Screenshot 'overview'
    Click $proc 'Настройки'
    (Field 'Дополнительные аргументы').SetValue('--lowvram')
    Until { $null -ne (Element 'Чтобы применить изменения, перезапустите ComfyUI.') } 5
    Click $proc 'Модели'
    Add-Model 'a.bin'
    $published = Join-Path $origin 'models/checkpoints/a.bin'
    Until { Test-Path -LiteralPath $published } 10
    Add-Model 'slow.bin'
    Until { @(Nodes $proc | Where-Object {$_.Current.Name -match '50 %'}).Count -gt 0 } 8
    Add-Model 'waiting.bin'
    Until { $null -ne (Element 'Ожидает') } 6
    $filter = Element 'Фильтр загрузок' 'ComboBox'
    if (!$filter) { throw 'Download filter control is missing' }
    [void][Stage8Window]::SetForegroundWindow($proc.MainWindowHandle)
    $filter.SetFocus()
    Start-Sleep -Milliseconds 180
    [Windows.Forms.SendKeys]::SendWait('{DOWN}')
    Until { (Config ui-settings).download_filter -eq 1 -and $null -eq (Element 'waiting.bin') -and $null -ne (Element 'slow.bin') } 6
    [Windows.Forms.SendKeys]::SendWait('{UP}')
    Until { (Config ui-settings).download_filter -eq 0 -and $null -ne (Element 'waiting.bin') } 6
    Screenshot 'models'
    Click $proc 'Сначала новые'
    Until { !(Config ui-settings).newest_first } 5
    Until { (Element 'a.bin').Current.BoundingRectangle.Top -lt (Element 'slow.bin').Current.BoundingRectangle.Top } 5
    Click $proc 'Очистка…'
    Click $proc 'Очистить все неактивные'
    Until { $null -eq (Element 'waiting.bin') -and $null -eq (Element 'a.bin') -and $null -ne (Element 'slow.bin') } 8
    if (!(Test-Path -LiteralPath $published)) { throw 'Published file removed with history' }
    New-Item -ItemType File -Path (Join-Path $origin 'finish-download') | Out-Null
    Until { $null -ne (Element 'Готово') } 8
    Click $proc 'Обзор'
    Click $proc 'Остановить'
    Until { $null -ne (Element 'Запустить' 'Button') } 10
    Click $proc 'Очистить консоль'
    Until { (Field 'Консоль процессов').Current.Value -eq '' } 5
    if (!(Get-Content -Raw (Journal $one)).Contains('Остановлен')) { throw 'Console clear affected log' }
    Click $proc 'Свернуть навигацию'
    Close $proc
    $proc = Open $one
    Until { $null -ne (Element 'Развернуть навигацию' 'Button') } 6
    Click $proc 'Модели'
    Until { $null -ne (Element 'slow.bin') -and $null -ne (Element 'Сначала старые' 'Button') } 6
    [void][Stage8Window]::SetWindowPos($proc.MainWindowHandle,[IntPtr]::Zero,0,0,900,605,0x0006)
    Click $proc 'Настройки'
    Screenshot 'settings-narrow'
    Close $proc
    $proc = Open $two
    Click $proc 'Установить'
    Until { $null -ne (Dialog 'Установка ComfyUI') } 8
    Close-Dialog 'Установка ComfyUI'
    if (Test-Path -LiteralPath (Join-Path $two 'venv')) { throw 'Cancel created an installation' }
    Write-Output 'PASS Stage 8 desktop smoke test'
} finally {
    Close $proc
    if ($previousForeground -ne [IntPtr]::Zero) {
        [void][Stage8Window]::SetForegroundWindow($previousForeground)
    }
    if ($clipboardAvailable) {
        if ($original) { [Windows.Forms.Clipboard]::SetDataObject($original,$true) }
        else { [Windows.Forms.Clipboard]::Clear() }
    }
}

