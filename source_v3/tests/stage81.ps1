param([Parameter(Mandatory)][string]$Executable, [Parameter(Mandatory)][string]$TestRoot)
$ErrorActionPreference = 'Stop'
# Isolated instance, UI Automation and capture helpers from stage 8.
$helpers = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot 'stage8.ps1')
$stage81ScriptRoot = $PSScriptRoot
$common = $helpers.Split([char]10,2)[1].Split('$listener = [Net.Sockets.TcpListener]',2,[StringSplitOptions]::None)[0]
. ([scriptblock]::Create($common.Replace('$PSScriptRoot','$stage81ScriptRoot')))

function Bounds($label, $type) {
    Until { $null -ne (Element $label $type) } 8
    (Element $label $type).Current.BoundingRectangle
}
function Receive-Request($method) {
    Until { $listener.Pending() } 10
    $connection = $listener.AcceptTcpClient()
    $connection.ReceiveTimeout = 4000
    $reader = [IO.StreamReader]::new($connection.GetStream(),[Text.Encoding]::ASCII,$false,1024,$true)
    try {
        $line = $reader.ReadLine()
        if ($line -notlike "$method *") { throw "Expected $method, got $line" }
        while ($reader.ReadLine()) {}
        return $connection
    } catch { $connection.Dispose(); throw }
    finally { $reader.Dispose() }
}
function Reply($connection, $status, $length, [string]$body = '') {
    try {
        $crlf = [string][char]13 + [char]10
        $data = [Text.Encoding]::ASCII.GetBytes(@("HTTP/1.1 $status", "Content-Length: $length", 'Connection: close', '', $body) -join $crlf)
        $connection.GetStream().Write($data)
    } finally { $connection.Dispose() }
}
function Chevron-Frame($name) {
    Screenshot $name
    $area = Bounds 'Автопрокрутка' 'CheckBox'
    $window = [Stage8Window+Bounds]::new()
    [void][Stage8Window]::GetWindowRect($proc.MainWindowHandle,[ref]$window)
    $full = [Drawing.Bitmap]::new((Join-Path $base "$name.png"))
    try {
        $dpi = [Stage8Window]::GetDpiForWindow($proc.MainWindowHandle) / 96.0
        $left = [int]($area.Left - $window.Left + 10 * $dpi)
        $top = [int]($area.Top - $window.Top + 8 * $dpi)
        $total = 0
        for ($y=0; $y -lt [int](16 * $dpi); $y++) {
            for ($x=0; $x -lt [int](23 * $dpi); $x++) {
                $total += $full.GetPixel($left+$x,$top+$y).R * $(if ($y -lt 8 * $dpi) { 1 } else { -1 })
            }
        }
        $total / ($dpi * $dpi)
    } finally { $full.Dispose() }
}
function Capture-NavigationHover($name) {
    $bounds = Bounds 'Модели' 'Button'
    [void][Stage8Window]::SetCursorPos([int]($bounds.Left + 22),[int]($bounds.Top + 16))
    Start-Sleep -Milliseconds 900
    $window = [Stage8Window+Bounds]::new()
    [void][Stage8Window]::GetWindowRect($proc.MainWindowHandle,[ref]$window)
    $bitmap = [Drawing.Bitmap]::new($window.Right-$window.Left,$window.Bottom-$window.Top)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($window.Left,$window.Top,0,0,$bitmap.Size)
        $bitmap.Save((Join-Path $base "$name.png"),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
}

$proc = $null
$previousForeground = [Stage8Window]::GetForegroundWindow()
$previousPoint = [Stage8Window+Point]::new()
[void][Stage8Window]::GetCursorPos([ref]$previousPoint)
$clipboard = [Windows.Forms.Clipboard]::GetDataObject()
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
try {
    Git $origin @('init','-b','main')
    [IO.Directory]::CreateDirectory((Join-Path $origin 'comfy')) | Out-Null
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),'')
    [IO.File]::WriteAllText((Join-Path $origin 'main.py'),'# UI fixture')
    Git $origin @('add','requirements.txt','main.py')
    Git $origin @('commit','-m','Stage 8.1 fixture')
    Git $origin @('tag','v0.0.1')
    Git $origin @('switch','--detach','v0.0.1')
    Git $origin @('remote','add','origin',$origin)
    & python -I -m venv (Join-Path $origin 'venv')
    if ($LASTEXITCODE) { throw 'Fixture venv creation failed' }
    foreach ($module in @('torch','torchvision','comfyui_frontend_package')) {
        '__version__ = "fixture"' | Set-Content -LiteralPath (Join-Path $origin "venv/Lib/site-packages/$module.py")
    }
    SetProfile $one $origin 8188
    $proc = Open $one
    [void][Stage8Window]::SetForegroundWindow($proc.MainWindowHandle)
    [void][Stage8Window]::SetWindowPos($proc.MainWindowHandle,[IntPtr]::Zero,0,0,900,605,0x0006)
    [void][Stage8Window]::SetCursorPos(4,4)

    $version = Bounds 'v0.0.1' 'Text'; $badge = Bounds 'Актуальна' 'Text'
    if ([Math]::Abs($version.Top - $badge.Top) -gt 6) { throw 'Version and status are not on the same line' }
    $title = Bounds 'Консоль' 'Text'
    foreach ($action in @('Автопрокрутка','Очистить консоль','Развернуть консоль')) {
        $type = if ($action -eq 'Автопрокрутка') { 'CheckBox' } else { 'Button' }
        $position = Bounds $action $type
        if ([Math]::Abs(($position.Top + $position.Height/2) - ($title.Top + $title.Height/2)) -gt 6) { throw "Misaligned toolbar action $action" }
    }
    $activeFrames = @(1..5 | ForEach-Object { Chevron-Frame "chevrons-active-$_" }) | Measure-Object -Minimum -Maximum
    if ($activeFrames.Maximum - $activeFrames.Minimum -lt 200) { throw 'The enabled chevrons did not alternate' }
    $toggle = (Element 'Автопрокрутка' 'CheckBox').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    $toggle.Toggle()
    Until { (Config ui-settings).auto_scroll -eq $false } 5
    Start-Sleep -Milliseconds 800
    $staticFrames = @(1..3 | ForEach-Object { Chevron-Frame "chevrons-inactive-$_" }) | Measure-Object -Minimum -Maximum
    if ($staticFrames.Maximum - $staticFrames.Minimum -gt 50) { throw 'The disabled chevrons changed brightness' }
    $toggle.Toggle()
    Until { (Config ui-settings).auto_scroll -eq $true } 5
    Click $proc 'Копировать локальный адрес'
    Until { [Windows.Forms.Clipboard]::GetText() -eq 'http://127.0.0.1:8188' } 5
    Screenshot 'overview'
    Capture-NavigationHover 'navigation-expanded'
    Click $proc 'Свернуть навигацию'
    Until { (Config ui-settings).compact_navigation } 5
    [void][Stage8Window]::SetCursorPos(4,4)
    Start-Sleep -Milliseconds 260
    Capture-NavigationHover 'navigation-collapsed'
    [void][Stage8Window]::SetCursorPos(4,4)
    Click $proc 'Развернуть навигацию'
    Start-Sleep -Milliseconds 260
    Write-Output 'PASS overview toolbar and chevron animation'

    Click $proc 'Модели'
    (Field 'Ссылка на модель').SetValue("http://127.0.0.1:$port/slow.bin")
    Start-Sleep -Milliseconds 200
    $button = Bounds 'Проверить ссылку' 'Button'; $queue = Bounds 'Загрузки' 'Text'; $link = Bounds 'Ссылка на модель' 'Edit'
    Click $proc 'Проверить ссылку'
    $held = Receive-Request 'HEAD'
    try {
        $pending = Bounds 'Проверка…' 'Button'
        Screenshot 'models-checking'
        $pendingQueue = Bounds 'Загрузки' 'Text'
        $pendingLink = Bounds 'Ссылка на модель' 'Edit'
        if (!$pending.Equals($button) -or !$pendingQueue.Equals($queue) -or !$pendingLink.Equals($link)) {
            throw "Geometry changed during validation. Button $button -> $pending, queue $queue -> $pendingQueue, link $link -> $pendingLink"
        }
    } finally { Reply $held '404 Not Found' 0 }
    Until { @(Nodes $proc | Where-Object {$_.Current.Name -match '404'}).Count -gt 0 } 8
    $inlineError = @(Nodes $proc | Where-Object {$_.Current.Name -match '404'})[0].Current.BoundingRectangle
    if ($inlineError.Top -lt $link.Bottom -or $inlineError.Top -ge $queue.Top -or !( (Bounds 'Загрузки' 'Text').Equals($queue) )) { throw 'Wrong location of inline error' }
    Screenshot 'models-error'
    Click $proc 'Обзор'
    Until { (Field 'Консоль процессов').Current.Value -match '404' } 5
    Screenshot 'console-output'
    Click $proc 'Модели'
    foreach ($name in @('first.safetensors','second-model-with-a-long-file-name.safetensors')) {
        (Field 'Ссылка на модель').SetValue("http://127.0.0.1:$port/$name")
        $published = if ($name.StartsWith('second')) { Bounds 'first.safetensors' 'Text' }
        Click $proc 'Проверить ссылку'
        $head = Receive-Request 'HEAD'
        try {
            if ($published -and !( (Bounds 'first.safetensors' 'Text').Equals($published) )) {
                throw 'Resolving shifted an existing download'
            }
        } finally { Reply $head '200 OK' 6 }
        Until { $null -ne (Element 'Версия или файл' 'ComboBox') } 8
        Click $proc 'В очередь'
        Reply (Receive-Request 'GET') '200 OK' 6 'abc123'
        Until { Test-Path -LiteralPath (Join-Path $origin "models/checkpoints/$name") } 8
    }
    $first = Bounds 'first.safetensors' 'Text'; $second = Bounds 'second-model-with-a-long-file-name.safetensors' 'Text'
    $scale = [Stage8Window]::GetDpiForWindow($proc.MainWindowHandle) / 96.0
    if ([Math]::Abs(($first.Top - $second.Top) / $scale - 55) -gt 3) { throw 'Wrong height or spacing of inactive cards' }
    Screenshot 'models'
    Click $proc 'Убрать'
    Until { $null -eq (Element 'second-model-with-a-long-file-name.safetensors') } 8
    if (!(Test-Path -LiteralPath (Join-Path $origin 'models/checkpoints/second-model-with-a-long-file-name.safetensors'))) { throw 'The icon removed the published file' }
    Write-Output 'PASS model validation geometry, inline errors and compact cards'

    Click $proc 'Система'
    foreach ($name in @('Процессор','ОЗУ','Видеокарта','Видеопамять','Драйвер','Python','PyTorch','Целостность')) { $null = Bounds $name 'Text' }
    $widths = @('Диагностика','Проверить обновления','Сохранить отчёт' | ForEach-Object { (Bounds $_ 'Button').Width })
    if (($widths | Measure-Object -Maximum).Maximum - ($widths | Measure-Object -Minimum).Minimum -gt 2) { throw 'Unequal maintenance columns' }
    Screenshot 'system'

    Click $proc 'Настройки'
    $heading = Bounds 'Настройки' 'Text'; $input = Bounds 'Порт HTTP' 'Edit'
    if ($input.Width / $scale -gt 108) { throw 'The port input is too wide' }
    foreach ($label in @('Проверять обновления при запуске','Открывать браузер после запуска','Запускать ComfyUI Manager','Доступ по локальной сети')) {
        $null = Bounds $label 'Button'
        (Element $label 'Button').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    }
    Until { (Config settings).lan -and (Config settings).auto_browser } 8
    $save = Bounds 'Настройки сохранены' 'Text'
    if ([Math]::Abs(($save.Top + $save.Height/2) - ($heading.Top + $heading.Height/2)) -gt 6 -or $save.Left -le $heading.Left) { throw 'The save indicator is not in the page header' }
    Screenshot 'settings'
    Write-Output 'PASS maintenance grid, settings switches and header indicator'
} finally {
    $listener.Stop()
    Close $proc
    if ($clipboard) { [Windows.Forms.Clipboard]::SetDataObject($clipboard,$true) }
    else { [Windows.Forms.Clipboard]::Clear() }
    [void][Stage8Window]::SetCursorPos($previousPoint.X,$previousPoint.Y)
    if ($previousForeground -ne [IntPtr]::Zero) { [void][Stage8Window]::SetForegroundWindow($previousForeground) }
}

