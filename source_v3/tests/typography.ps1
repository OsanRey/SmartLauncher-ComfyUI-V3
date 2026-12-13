param([Parameter(Mandatory)][string]$Executable, [Parameter(Mandatory)][string]$TestRoot)
$ErrorActionPreference = 'Stop'
# Reuse the isolated executable copy and Windows UI Automation helpers.
$typographyScriptRoot = $PSScriptRoot
$helpers = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot 'stage8.ps1')
$common = $helpers.Split([char]10,2)[1]
$common = $common.Substring(0,$common.IndexOf('function Drag-Divider'))
. ([scriptblock]::Create($common.Replace('$PSScriptRoot','$typographyScriptRoot')))

function Locate($label, $type) {
    try { Until { $null -ne (Element $label $type) } 8 }
    catch {
        $seen = (Nodes $proc | ForEach-Object {$_.Current.Name}) -join ' | '
        throw "Missing $type $label. Visible controls $seen"
    }
    Element $label $type
}

function Measure-TextEdge($name, $rectangle) {
    $bounds = [Stage8Window+Bounds]::new()
    if (![Stage8Window]::GetWindowRect($proc.MainWindowHandle,[ref]$bounds)) { throw 'Cannot get window bounds' }
    $image = [Drawing.Bitmap]::new((Join-Path $base "$name.png"))
    try {
        $left = [int]($rectangle.Left - $bounds.Left)
        $top = [int]($rectangle.Top - $bounds.Top)
        # This heading is on the plain panel surface. Count the alpha-blended pixels at glyph edges.
        $background = $image.GetPixel($left,$top)
        $solid = 0
        $intermediate = 0
        for ($y=$top; $y -lt [Math]::Min($image.Height,$top + [int]$rectangle.Height); $y++) {
            for ($x=$left; $x -lt [Math]::Min($image.Width,$left + [int]$rectangle.Width); $x++) {
                $sample = $image.GetPixel($x,$y)
                $level = ($sample.R - $background.R) / (232.0 - $background.R)
                if ($level -ge 0.87) { $solid++ }
                if ($level -lt 0.87 -and $level -gt 0.10) {
                    $green = $background.G + $level * (235 - $background.G)
                    $blue = $background.B + $level * (243 - $background.B)
                    if ([Math]::Abs($sample.G-$green) -le 3 -and [Math]::Abs($sample.B-$blue) -le 3) { $intermediate++ }
                }
            }
        }
        if ($solid -lt 30 -or $intermediate -lt 30) { throw "Missing solid or smoothly blended Onest pixels for $name" }
        Write-Output "Glyph raster $name gives $solid solid and $intermediate antialiased pixels"
        return
    } finally { $image.Dispose() }
}

$previousScale = $env:SLINT_SCALE_FACTOR
$foreground = [Stage8Window]::GetForegroundWindow()
$point = [Stage8Window+Point]::new()
[void][Stage8Window]::GetCursorPos([ref]$point)
$proc = $null
try {
    foreach ($percent in @(100,125,150)) {
        $scale = $percent/100.0
        $env:SLINT_SCALE_FACTOR = $scale.ToString([Globalization.CultureInfo]::InvariantCulture)
        $profileDir = New-Item -ItemType Directory -Path (Join-Path $base "dpi-$percent")
        Copy-Item -LiteralPath $exe -Destination (Join-Path $profileDir.FullName 'SmartLauncher3.exe')
        $proc = Open $profileDir.FullName
        [void][Stage8Window]::SetForegroundWindow($proc.MainWindowHandle)
        [void][Stage8Window]::SetWindowPos($proc.MainWindowHandle,[IntPtr]::Zero,0,0,[int](900*$scale),[int](605*$scale),0x0006)
        Start-Sleep -Milliseconds 400

        Screenshot "overview-$percent"
        $nav = (Locate 'Модели' 'Button').Current.BoundingRectangle
        if ([Math]::Abs($nav.Height - 32*$scale) -gt 2) { throw "32 logical pixels scaled incorrectly at $percent%" }
        $title = (Locate 'Консоль' 'Text').Current.BoundingRectangle
        $null = Locate 'Каталог ComfyUI' 'Text'
        $null = Locate 'Каталог ComfyUI' 'Edit'
        Measure-TextEdge "overview-$percent" $title

        if ($percent -eq 125) {
            $area = (Locate 'Консоль процессов' 'Edit').Current.BoundingRectangle
            [void][Stage8Window]::SetCursorPos([int]($area.Left+60),[int]($area.Top+60))
            [Stage8Window]::mouse_event(8,0,0,0,[IntPtr]::Zero)
            [Stage8Window]::mouse_event(16,0,0,0,[IntPtr]::Zero)
            $null = Locate 'Выделить всё'
            Screenshot 'console-menu-125'
            [Windows.Forms.SendKeys]::SendWait('{ESC}')
            Until { $null -eq (Element 'Выделить всё') } 5
        }

        Click $proc 'Модели'
        $null = Locate 'Добавить модель' 'Text'
        $null = Locate 'Фильтр загрузок' 'ComboBox'
        Screenshot "models-$percent"
        Click $proc 'Система'
        $null = Locate 'Программная среда' 'Text'
        if ($percent -eq 125) {
            Click $proc 'Версия ComfyUI…'
            Until { $null -ne (Dialog 'Версия ComfyUI') } 8
            Close-Dialog 'Версия ComfyUI'
        }
        Screenshot "system-$percent"
        Click $proc 'Настройки'
        $null = Locate 'Аргументы запуска' 'Text'
        (Field 'Дополнительные аргументы').SetValue('--output-directory "Папка Ёж"')
        Until { $null -ne (Element 'Настройки сохранены' 'Text') } 8
        Screenshot "settings-$percent"
        if ($percent -eq 150) {
            Click $proc 'API-токены…'
            Until { $null -ne (Dialog 'API-токены') } 8
            Close-Dialog 'API-токены'
        }
        Close $proc
        $proc = $null
        Write-Output "PASS UI layout and antialiasing at $percent%"
    }
} finally {
    Close $proc
    $env:SLINT_SCALE_FACTOR = $previousScale
    [void][Stage8Window]::SetCursorPos($point.X,$point.Y)
    if ($foreground -ne [IntPtr]::Zero) { [void][Stage8Window]::SetForegroundWindow($foreground) }
}
