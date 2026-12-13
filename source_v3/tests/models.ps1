# Run on an interactive Windows desktop with the existing isolated acceptance installation.
param([string]$Executable = "$PSScriptRoot\..\..\release_v3\SmartLauncher3.exe")
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$helpers = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot 'revision.ps1')
. ([scriptblock]::Create($helpers.Substring($helpers.IndexOf('function Until'), $helpers.IndexOf('$first=$null;') - $helpers.IndexOf('function Until'))))
$fixture = (Resolve-Path "$PSScriptRoot\..\acceptance\comfy-cuda").Path
$base = New-Item -ItemType Directory ("$PSScriptRoot\..\acceptance\models-" + [guid]::NewGuid())
$base = $base.FullName
Copy-Item -LiteralPath $Executable -Destination (Join-Path $base 'SmartLauncher3.exe')
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$name = 'launcher-test-' + [guid]::NewGuid() + '.bin'
$target = Join-Path $fixture "models\checkpoints\$name"
if ((Get-Item (Split-Path $target)).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Fixture destination must be local' }
function Field($label) {
    @(Nodes $proc | Where-Object {$_.Current.Name -eq $label -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit})[0]
}
function Open-TestWindow {
    $script:proc = Start-Process -FilePath (Join-Path $base 'SmartLauncher3.exe') -WorkingDirectory $base -PassThru
    $filter = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$proc.Id)
    Until {
        $wins = [Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$filter)
        $script:dashboard = @($wins | Where-Object {$_.Current.Name -eq 'Smart Launcher 3'})[0]
        $null -ne $dashboard
    }
}
function Nodes($p) {
    $dashboard.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
}
function Assert-Destination([bool]$done) {
    Until { @(Nodes $proc | Where-Object {$_.Current.Name -eq 'models\checkpoints'}).Count -eq 1 }
    $buttons = @(Nodes $proc | Where-Object {$_.Current.Name -eq 'Показать в папке' -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button})
    if ($buttons.Count -ne [int]$done) { throw 'Incorrect Explorer action for queue state' }
}
function Close-TestWindow {
    if ($proc -and !$proc.HasExited -and $dashboard) {
        $dashboard.GetCurrentPattern([Windows.Automation.WindowPattern]::Pattern).Close()
        if (!$proc.WaitForExit(12000)){throw 'Launcher did not exit'}
    }
}
function Receive {
    Until {$listener.Pending()} 30
    $s = $listener.AcceptTcpClient()
    $s.ReceiveTimeout = 4000
    $reader = [IO.StreamReader]::new($s.GetStream())
    $lines = @()
    while($line = $reader.ReadLine()){ $lines += $line }
    return @{socket=$s; request=($lines -join ' ')}
}
function Respond($s,$headers) {
    $data = [Text.Encoding]::ASCII.GetBytes(($headers -join "`r`n") + "`r`n`r`n")
    $s.GetStream().Write($data,0,$data.Length)
}
$sockets = @()
try {
    SetProfile $base $fixture 18564
    Open-TestWindow
    Click $proc 'Настройки'
    Click $proc 'API-токены…'
    foreach ($label in @('Токен Civitai','Токен Hugging Face')) {
        $node = Field $label
        if (!$node.Current.IsPassword) {throw "Unmasked field: $label"}
        $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('fixture-token-only')
    }
    Click $proc 'Сохранить токены'
    Click $proc 'Модели'
    (Field 'Ссылка на модель').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue("http://127.0.0.1:$port/$name")
    Click $proc 'Проверить ссылку'
    $head = Receive
    if ($head.request -notmatch '^HEAD ' -or $head.request -match 'Authorization') {throw 'Unexpected request headers'}
    Respond $head.socket @('HTTP/1.1 200 OK','Content-Length: 524288','Connection: close')
    $head.socket.Dispose()
    Click $proc 'В очередь'
    $first = Receive
    $sockets += $first.socket
    Respond $first.socket @('HTTP/1.1 200 OK','ETag: "fixture"','Content-Length: 524288')
    $data = [byte[]]::new(262144)
    $first.socket.GetStream().Write($data,0,$data.Length)
    Until {@(Nodes $proc | Where-Object {$_.Current.Name -match '50 %'}).Count}
    Assert-Destination $false
    Click $proc 'Отменить'
    Until {@(Nodes $proc | Where-Object {$_.Current.Name -match 'Отменено'}).Count}
    Assert-Destination $false
    Click $proc 'Повторить'
    $retry = Receive
    $sockets += $retry.socket
    if ($retry.request -notmatch 'Range: bytes=262144-') {throw 'Expected resume after cancellation'}
    Respond $retry.socket @('HTTP/1.1 206 Partial Content','ETag: "fixture"','Content-Range: bytes 262144-524287/524288','Content-Length: 262144')
    Click $proc 'Обзор'
    Click $proc 'Запустить'
    Until {try{(Invoke-RestMethod 'http://127.0.0.1:18564/system_stats' -TimeoutSec 2).system.comfyui_version}catch{$false}} 40
    Click $proc 'Модели'
    if (Test-Path -LiteralPath $target) {throw 'Partial model visible'}
    Close-TestWindow
    $first.socket.Dispose()
    Open-TestWindow
    $resume = Receive
    $sockets += $resume.socket
    if ($resume.request -notmatch 'Range: bytes=262144-') {throw 'Expected resume after restart'}
    Respond $resume.socket @('HTTP/1.1 206 Partial Content','Content-Range: bytes 262144-524287/524288','Content-Length: 262144','Connection: close')
    $resume.socket.GetStream().Write($data,0,$data.Length)
    Until {(Test-Path -LiteralPath $target) -and (Get-Item -LiteralPath $target).Length -eq 524288}
    Click $proc 'Модели'
    Until {@(Nodes $proc | Where-Object {$_.Current.Name -match 'Готово'}).Count}
    Assert-Destination $true
    Close-TestWindow
    # A completed row must retain its installation when another root is selected.
    SetProfile $base $base 18564
    Open-TestWindow
    Click $proc 'Модели'
    Assert-Destination $true
    $shell = New-Object -ComObject Shell.Application
    $oldWindows = @($shell.Windows() | ForEach-Object {$_.HWND})
    Click $proc 'Показать в папке'
    Until {
        foreach ($window in $shell.Windows()) {
            try {
                if ($window.Document.Folder.Self.Path -eq (Split-Path $target) -and
                    $window.Document.SelectedItems().Item(0).Path -eq $target) {
                    if ($window.HWND -notin $oldWindows) { $window.Quit() }
                    return $true
                }
            } catch { continue }
        }
        return $false
    }
    if ((Get-Content -Raw -LiteralPath (Journal $base)) -match 'fixture-token-only'){throw 'Secret in journal'}
    Write-Output 'PASS masked settings, direct metadata, progress, cancellation and retry, model folder, simultaneous ComfyUI, navigation, restart and HTTP Range'
} catch {
    if ($proc -and !$proc.HasExited) {
        Write-Host "Window: $($proc.MainWindowTitle); responding: $($proc.Responding)"
        if ($dashboard) { Nodes $proc | Where-Object { !$_.Current.IsPassword } | Select-Object -First 16 | ForEach-Object {Write-Host $_.Current.ControlType.ProgrammaticName $_.Current.Name} }
    }
    throw
} finally {
    if ($dashboard) {Close-TestWindow} else {Close $proc}
    foreach($socket in $sockets){$socket.Dispose()}
    $listener.Stop()
    if(Test-Path -LiteralPath $target){Remove-Item -LiteralPath $target}
}

