param([string]$Executable, [string]$TestRoot,[string]$Helpers=(Join-Path $PSScriptRoot 'revision.ps1'),[switch]$ConsoleOnly)
$helpers=Get-Content -Raw -Encoding UTF8 $Helpers
$helpers=$helpers.Substring(0,$helpers.IndexOf('$first=$null;')).Replace('param([string]$Executable, [string]$TestRoot)','')
. ([scriptblock]::Create($helpers))
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ConsoleTest {
    [StructLayout(LayoutKind.Explicit, Size=40)]
    struct Input {
        [FieldOffset(0)] public int type;
        [FieldOffset(10)] public ushort scan;
        [FieldOffset(12)] public uint flags;
    }
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [DllImport("user32.dll")] static extern uint SendInput(uint count, Input[] input, int size);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr handle);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint caller,uint other,bool attach);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr handle, out uint pid);
    [DllImport("user32.dll")] public static extern IntPtr GetKeyboardLayout(uint thread);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr LoadKeyboardLayout(string id,uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr handle,uint message,IntPtr wp,IntPtr lp);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr handle,IntPtr dc,uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr handle,out Rect bounds);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr handle);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint data,IntPtr extra);
    public static void Activate(IntPtr handle) {
        uint pid;
        uint current=GetCurrentThreadId();
        uint foreground=GetWindowThreadProcessId(GetForegroundWindow(),out pid);
        bool attached=foreground!=0 && current!=foreground && AttachThreadInput(current,foreground,true);
        try { SetForegroundWindow(handle); }
        finally { if(attached) AttachThreadInput(current,foreground,false); }
    }
    public static void Shortcut(ushort scan, bool extended) {
        uint flags=8U | (extended ? 1U : 0U);
        Input[] keys = {
            new Input{type=1,scan=0x1d,flags=8},
            new Input{type=1,scan=scan,flags=flags},
            new Input{type=1,scan=scan,flags=flags|2},
            new Input{type=1,scan=0x1d,flags=10}
        };
        if (SendInput((uint)keys.Length,keys,40)!=keys.Length) throw new Exception("SendInput failed");
    }
}
'@
function Find-Node($label){
    @(Nodes $proc | Where-Object {$_.Current.Name -eq $label})[0]
}
function Input-Value($label){
    $node=Find-Edit $label
    if(!$node){throw "Missing $label"}
    $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
}
function Find-Edit($label){
    @(Nodes $proc | Where-Object {$_.Current.Name -eq $label -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit})[0]
}
function Set-Field($label,$value){ (Input-Value $label).SetValue($value) }
function Focus-Field($label){
    (Find-Edit $label).SetFocus()
    Start-Sleep -Milliseconds 120
}
function Key($scan,[switch]$Extended){
    [ConsoleTest]::Shortcut($scan,$Extended.IsPresent)
    Start-Sleep -Milliseconds 140
}
function Layout($id){
    $layout=[ConsoleTest]::LoadKeyboardLayout($id,0)
    if($layout -eq [IntPtr]::Zero){throw "Keyboard layout not available: $id"}
    [void][ConsoleTest]::PostMessage($proc.MainWindowHandle,0x50,[IntPtr]::Zero,$layout)
    $expected=[Convert]::ToInt32($id,16) -band 0xffff
    Until { ([ConsoleTest]::GetKeyboardLayout($thread).ToInt64() -band 0xffff) -eq $expected } 6
}
function Copy-Text($label){
    Focus-Field $label
    Key 0x1e
    Key 0x2e
    [Windows.Forms.Clipboard]::GetText()
}
function Pane-Sample($label,$xOffset,$yOffset,$width,$height,[switch]$Glyphs,[string]$SaveTo){
    $node=if($label -eq 'Консоль процессов'){Find-Edit $label}else{Find-Node $label}
    if(!$node){throw "Missing render region: $label"}
    $window=[ConsoleTest+Rect]::new()
    if(![ConsoleTest]::GetWindowRect($proc.MainWindowHandle,[ref]$window)){throw 'Invalid window rect'}
    $area=$node.Current.BoundingRectangle
    $full=[Drawing.Bitmap]::new(($window.Right-$window.Left),($window.Bottom-$window.Top))
    try{
        $graphics=[Drawing.Graphics]::FromImage($full)
        try{
            $dc=$graphics.GetHdc()
            try { if(![ConsoleTest]::PrintWindow($proc.MainWindowHandle,$dc,2)){throw 'PrintWindow failed'} }
            finally{$graphics.ReleaseHdc($dc)}
        }finally{$graphics.Dispose()}
        if ($SaveTo) { $full.Save($SaveTo,[Drawing.Imaging.ImageFormat]::Png) }
        $region=[Drawing.Rectangle]::new(([int]$area.Left-$window.Left+$xOffset),([int]$area.Top-$window.Top+$yOffset),$width,$height)
        $crop=$full.Clone($region,$full.PixelFormat)
        try{
            if ($Glyphs) {
                $mask=[byte[]]::new($width*$height)
                for ($y=0; $y -lt $height; $y++) {
                    for ($x=0; $x -lt $width; $x++) {
                        $pixel=$crop.GetPixel($x,$y)
                        if ($pixel.R -ge 195) { $mask[$y*$width+$x]=2 }
                        elseif ($pixel.R -ge 130) { $mask[$y*$width+$x]=1 }
                    }
                }
                return ,$mask
            }
            $memory=[IO.MemoryStream]::new()
            try{
                $crop.Save($memory,[Drawing.Imaging.ImageFormat]::Png)
                $sha=[Security.Cryptography.SHA256]::Create()
                try { [Convert]::ToBase64String($sha.ComputeHash($memory.ToArray())) }
                finally{ $sha.Dispose() }
            }finally{$memory.Dispose()}
        }finally{$crop.Dispose()}
    }finally{$full.Dispose()}
}
function Drag-Console([switch]$Reverse){
    $area=(Find-Edit 'Консоль процессов').Current.BoundingRectangle
    $scale=[ConsoleTest]::GetDpiForWindow($proc.MainWindowHandle)/96.0
    $fromX=[int]($area.Left + 36*$scale)
    $fromY=[int]($area.Top + 132*$scale)
    $toX=[int]($area.Left + 263*$scale)
    $toY=[int]($area.Top + 216*$scale)
    if ($Reverse) {
        ($fromX,$toX)=($toX,$fromX)
        ($fromY,$toY)=($toY,$fromY)
    }
    [void][ConsoleTest]::SetCursorPos($fromX,$fromY)
    Start-Sleep -Milliseconds 100
    [ConsoleTest]::mouse_event(2,0,0,0,[IntPtr]::Zero)
    try {
        foreach ($step in 1..8) {
            [void][ConsoleTest]::SetCursorPos([int]($fromX+($toX-$fromX)*$step/8),[int]($fromY+($toY-$fromY)*$step/8))
            Start-Sleep -Milliseconds 30
        }
    } finally { [ConsoleTest]::mouse_event(4,0,0,0,[IntPtr]::Zero) }
    Start-Sleep -Milliseconds 140
}
function Copy-Selection {
    [Windows.Forms.Clipboard]::SetText('mouse-selection-pending')
    Key 0x2e
    Until { [Windows.Forms.Clipboard]::GetText() -ne 'mouse-selection-pending' } 3
    [Windows.Forms.Clipboard]::GetText()
}
$proc=$null
$original=[Windows.Forms.Clipboard]::GetDataObject()
$initialLayout=[IntPtr]::Zero
$foreground=[ConsoleTest]::GetForegroundWindow()
$pointer=[ConsoleTest+Point]::new()
[void][ConsoleTest]::GetCursorPos([ref]$pointer)
try{
    Git $origin @('init','-b','main')
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),'')
    [void][IO.Directory]::CreateDirectory((Join-Path $origin 'comfy'))
    [IO.File]::WriteAllText((Join-Path $origin 'main.py'), @"
import pathlib, time
for i in range(100):
    print(f"initial line {i:03} " + "abcdefghijklmnopqrstuvwxyz" * 2)
for n in (10, 50, 100):
    print(f"\x1b[32mTransfer {n}%\x1b[0m\r", end="", flush=True)
    time.sleep(0.2)
print()
print("\x1b]0;HIDDEN OSC\x07WARNING: retained")
print("  literal [value] <font> &amp; _hash_ `tick`\tend  ")
print()
for batch, count in (("second", 60), ("third", 60), ("fourth", 60), ("rollover", 820)):
    while not pathlib.Path(batch).is_file():
        time.sleep(0.05)
    for i in range(count):
        print(f"{batch} line {i:03} " + "zyxwvutsrqponmlkjihgfedcba" * 2)
    if batch == "rollover":
        pathlib.Path("rollover-sent").touch()
while True:
    time.sleep(0.2)
"@)
    Git $origin @('add','main.py','requirements.txt')
    Git $origin @('commit','-m','console fixture')
    & python -I -m venv (Join-Path $origin 'venv')
    if($LASTEXITCODE -ne 0){throw 'venv failed'}
    foreach($module in @('torch','torchvision','comfyui_frontend_package')){
        '__version__ = "fixture"' | Set-Content -LiteralPath (Join-Path $origin "venv/Lib/site-packages/$module.py")
    }
    SetProfile $one $origin 18436
    $proc=Open $one
    [void](New-Object -ComObject WScript.Shell).AppActivate($proc.Id)
    [ConsoleTest]::Activate($proc.MainWindowHandle)
    Until {[ConsoleTest]::GetForegroundWindow() -eq $proc.MainWindowHandle} 5
    $processId=[uint32]0
    $thread=[ConsoleTest]::GetWindowThreadProcessId($proc.MainWindowHandle,[ref]$processId)
    $initialLayout=[ConsoleTest]::GetKeyboardLayout($thread)
    if (!$ConsoleOnly) {
    foreach($lang in @('00000409','00000419')){
        Layout $lang
        Click $proc 'Настройки'
        $fields=@('Порт HTTP','Дополнительные аргументы')
        foreach($field in $fields){
            Set-Field $field 'replace-me'
            Focus-Field $field
            [Windows.Forms.Clipboard]::SetText('shortcut-check')
            Key 0x1e
            Key 0x2f
            if((Input-Value $field).Current.Value -ne 'shortcut-check'){throw "Ctrl+A / Ctrl+V failed for $lang $field"}
            Key 0x1e
            [Windows.Forms.Clipboard]::SetText('before-copy')
            Key 0x2e
            Until { [Windows.Forms.Clipboard]::GetText() -eq 'shortcut-check' } 3
            [Windows.Forms.Clipboard]::SetText('before-cut')
            Key 0x2d
            if((Input-Value $field).Current.Value -ne '' -or [Windows.Forms.Clipboard]::GetText() -ne 'shortcut-check'){throw "Ctrl+X failed for $lang $field"}
        }
        Write-Host "PASS A/C/X/V in settings fields on $lang"
    }
    Set-Field 'Порт HTTP' '18436'
    Set-Field 'Дополнительные аргументы' ''
    }
    Click $proc 'Обзор'
    Click $proc 'Запустить'
    Until {(Input-Value 'Консоль процессов').Current.Value -match 'WARNING: retained'}
    $hashes=[Collections.Generic.HashSet[string]]::new()
    for($i=0;$i -lt 6;$i++){
        [void]$hashes.Add((Pane-Sample 'Выполняется' 2 2 24 24))
        Start-Sleep -Milliseconds 170
    }
    if($hashes.Count -lt 3){throw 'Indeterminate indicator did not animate'}
    Write-Host "PASS unknown-duration indicator animated in $($hashes.Count) distinct frames"

    foreach($lang in @('00000409','00000419')){
        Layout $lang
        $log=Copy-Text 'Консоль процессов'
        if($log -notmatch 'Transfer 100%' -or $log -match 'Transfer (10|50)%|HIDDEN OSC|\x1b' -or $log -notmatch 'WARNING: retained'){throw "Unexpected console output on $lang"}
        [Windows.Forms.Clipboard]::SetText('unchanged')
        Key 0x2d
        Key 0x2f
        if([Windows.Forms.Clipboard]::GetText() -ne 'unchanged' -or (Input-Value 'Консоль процессов').Current.Value -ne $log){throw "Read-only console changed on $lang"}
        Write-Host "PASS console Ctrl+A/C and read-only Ctrl+X/V on $lang"
    }
    $auto=Find-Node 'Автопрокрутка'
    $toggle=$auto.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    if($toggle.Current.ToggleState -ne [Windows.Automation.ToggleState]::On){throw 'Autoscroll does not start on'}
    $toggle.Toggle()
    Until {$toggle.Current.ToggleState -eq [Windows.Automation.ToggleState]::Off} 6
    Focus-Field 'Консоль процессов'
    Key 0x47 -Extended
    (Find-Node 'Автопрокрутка').SetFocus()
    Start-Sleep -Milliseconds 250
    $top=Pane-Sample 'Консоль процессов' 18 24 290 90
    Focus-Field 'Консоль процессов'
    Key 0x51 -Extended
    (Find-Node 'Автопрокрутка').SetFocus()
    Start-Sleep -Milliseconds 250
    $position=Pane-Sample 'Консоль процессов' 18 24 290 90
    if($position -eq $top){throw 'Could not scroll to a manual position away from the top'}
    New-Item -ItemType File -Path (Join-Path $origin 'second') | Out-Null
    Until {(Input-Value 'Консоль процессов').Current.Value -match 'second line 059'}
    if((Pane-Sample 'Консоль процессов' 18 24 290 90) -ne $position){throw 'Manual viewport shifted on append'}
    Click $proc 'Модели'
    Click $proc 'Обзор'
    Until {$null -ne (Find-Edit 'Консоль процессов')}
    (Find-Node 'Автопрокрутка').SetFocus()
    Start-Sleep -Milliseconds 250
    if((Pane-Sample 'Консоль процессов' 18 24 290 90) -ne $position){throw 'Manual viewport shifted on tab change'}
    (Find-Node 'Автопрокрутка').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    Start-Sleep -Milliseconds 180
    $follow=Pane-Sample 'Консоль процессов' 18 24 290 90
    if($follow -eq $position){throw 'Enabling autoscroll did not move to latest output'}
    New-Item -ItemType File -Path (Join-Path $origin 'third') | Out-Null
    Until {(Input-Value 'Консоль процессов').Current.Value -match 'third line 059'}
    Start-Sleep -Milliseconds 250
    $newFollow=Pane-Sample 'Консоль процессов' 18 24 290 90
    if($newFollow -eq $follow){throw 'Autoscroll failed to follow appended output'}
    Focus-Field 'Консоль процессов'
    Key 0x4f -Extended
    (Find-Node 'Автопрокрутка').SetFocus()
    Start-Sleep -Milliseconds 250
    if((Pane-Sample 'Консоль процессов' 18 24 290 90) -ne $newFollow){throw 'Autoscroll did not reach end'}
    Layout '00000409'
    $before=Pane-Sample 'Консоль процессов' 18 100 380 155 -Glyphs -SaveTo (Join-Path $base 'before-selection.png')
    Drag-Console
    $selection=Copy-Selection
    $all=(Input-Value 'Консоль процессов').Current.Value
    if (($selection.Split([char]10).Count -lt 3) -or !$all.Contains($selection)) {
        throw 'Mouse selection did not copy a contiguous range across multiple lines'
    }
    $after=Pane-Sample 'Консоль процессов' 18 100 380 155 -Glyphs -SaveTo (Join-Path $base 'after-selection.png')
    $delta=0
    $ink=0
    for($i=0; $i -lt $before.Length; $i++){
        if ($before[$i] -eq 2 -or $after[$i] -eq 2) { $ink++ }
        if ([Math]::Abs($before[$i]-$after[$i]) -eq 2) { $delta++ }
    }
    if ($ink -eq 0 -or $delta/$ink -gt 0.06) { throw "Selecting text displaced glyphs ($delta of $ink pixels)" }
    Write-Host "PASS selected glyph alignment ($delta of $ink strong pixels beyond tolerance)"
    Start-Sleep -Milliseconds 600
    Drag-Console -Reverse
    if ((Copy-Selection) -ne $selection) { throw 'The reverse drag copied a different range' }
    $viewport=Pane-Sample 'Консоль процессов' 18 24 290 80
    New-Item -ItemType File -Path (Join-Path $origin 'fourth') | Out-Null
    Until {(Input-Value 'Консоль процессов').Current.Value -match 'fourth line 059'}
    if ((Copy-Selection) -ne $selection) { throw 'Incoming messages changed the copied selection' }
    if ((Pane-Sample 'Консоль процессов' 18 24 290 80) -ne $viewport) { throw 'Autoscroll moved the selection viewport' }
    New-Item -ItemType File -Path (Join-Path $origin 'rollover') | Out-Null
    Until { Test-Path (Join-Path $origin 'rollover-sent') } 5
    Start-Sleep -Milliseconds 500
    if ((Copy-Selection) -ne $selection) { throw 'History eviction changed the copied selection' }
    [ConsoleTest]::mouse_event(2,0,0,0,[IntPtr]::Zero)
    [ConsoleTest]::mouse_event(4,0,0,0,[IntPtr]::Zero)
    Until {(Input-Value 'Консоль процессов').Current.Value -match 'rollover line 819'} 5
    Focus-Field 'Консоль процессов'
    Key 0x4f -Extended
    if ((Pane-Sample 'Консоль процессов' 18 24 290 80) -eq $viewport) { throw 'The new messages were not reachable after selecting text' }
    Write-Host "PASS mouse selection in both directions, stable glyph positions and copying during live output"
    Click $proc 'Отменить'
    Until {(Get-Content (Journal $one) -Encoding UTF8) -match 'Сервер · Операция отменена'}
    Write-Host 'PASS manual console viewport survived new messages and tab changes, enabled autoscroll followed the end'
}finally{
    if($proc -and !$proc.HasExited -and $initialLayout -ne [IntPtr]::Zero){
        [void][ConsoleTest]::PostMessage($proc.MainWindowHandle,0x50,[IntPtr]::Zero,$initialLayout)
    }
    Close $proc
    [void][ConsoleTest]::SetCursorPos($pointer.X,$pointer.Y)
    if($foreground -ne [IntPtr]::Zero){[ConsoleTest]::Activate($foreground)}
    if($original){[Windows.Forms.Clipboard]::SetDataObject($original,$true)}else{[Windows.Forms.Clipboard]::Clear()}
}
