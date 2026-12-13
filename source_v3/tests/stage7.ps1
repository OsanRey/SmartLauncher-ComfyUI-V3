param([Parameter(Mandatory)][string]$Executable, [string]$Existing, [switch]$Install, [switch]$Offline, [int]$Port=19277, [string]$ResumeFolder, [switch]$CheckConfiguration,
    [string]$TestArea=(Join-Path $PSScriptRoot '../acceptance'))
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$area=(Resolve-Path $TestArea).Path
$folder=if ($ResumeFolder) {(Resolve-Path $ResumeFolder).Path} else {(New-Item -ItemType Directory -Path (Join-Path $area ('stage7-gui-'+[guid]::NewGuid()))).FullName}
Write-Output "Fixture $folder"
$file=Join-Path $folder 'SmartLauncher3.exe'
Copy-Item -LiteralPath $Executable -Destination $file -Force
$license=Join-Path (Split-Path (Resolve-Path $Executable).Path) 'Font-Licenses.txt'
if (Test-Path -LiteralPath $license) { Copy-Item -LiteralPath $license -Destination $folder }
$profile=Join-Path $folder '.smart-launcher-v3'
if ($Existing) {
    $null=New-Item -ItemType Directory -Force $profile
    @{root=(Resolve-Path $Existing).Path;port=$Port;auto_check=$true} | ConvertTo-Json | Set-Content -Encoding utf8NoBOM (Join-Path $profile 'settings.json')
}
if ($Offline) {$env:HTTPS_PROXY='http://127.0.0.1:1'}
$env:GIT_TERMINAL_PROMPT='0'
function Launch {
    $script:proc=Start-Process -FilePath $file -WorkingDirectory $folder -PassThru -WindowStyle Hidden
}
function Find-Control($title,$name,[int]$seconds=30,[bool]$allowDisabled=$false,$requiredPattern=$null) {
    $watch=[Diagnostics.Stopwatch]::StartNew()
    do {
        if($proc.HasExited){throw "EXE exited $($proc.ExitCode)"}
        $windows=[Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,[Windows.Automation.Condition]::TrueCondition)
        foreach($w in $windows){
            if($w.Current.ProcessId -ne $proc.Id -or $w.Current.Name -ne $title){continue}
            $items=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
            foreach($item in $items){
                if($item.Current.Name -notlike $name -or (!$item.Current.IsEnabled -and !$allowDisabled)){continue}
                $available=$null
                if(!$requiredPattern -or $item.TryGetCurrentPattern($requiredPattern,[ref]$available)){return $item}
            }
        }
        Start-Sleep -Milliseconds 250
    }while($watch.Elapsed.TotalSeconds -lt $seconds)
    throw "Timeout $title / $name. Controls: $(@($items|ForEach-Object {$_.Current.Name}) -join ' | ')"
}
function Click($title,$name,[int]$seconds=30){
    $pattern=[Windows.Automation.InvokePattern]::Pattern
    $item=Find-Control $title $name $seconds $false $pattern
    $item.GetCurrentPattern($pattern).Invoke()
}
function Close-Test {
    if(!$proc.HasExited){[void]$proc.CloseMainWindow();if(!$proc.WaitForExit(20000)){$proc.Kill();throw 'GUI did not close'}}
}
$main='Smart Launcher V3'
$config='Установка ComfyUI'
Launch
try{
    if(!$Existing -and !$ResumeFolder){
        Click $main 'Установить'
        if($CheckConfiguration){
            Click $config 'Проверить конфигурацию'
            $null=Find-Control $config 'Подтвердить' 180
            Write-Output 'PASS configuration in the distribution directory'
        }
        Click $config 'Отмена'
        if(@(Get-ChildItem -LiteralPath $folder -Force|Where-Object Name -NotIn 'SmartLauncher3.exe','Font-Licenses.txt','.smart-launcher-v3').Count){throw 'Cancelled configuration changed installation'}
        Write-Output 'PASS cancellation'
        if($Install){
            Click $main 'Установить'
            $gpu=Find-Control $config 'NVIDIA CUDA*' 30 $true ([Windows.Automation.TogglePattern]::Pattern)
            $toggle=$gpu.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            if($toggle.Current.ToggleState -eq 'On'){$toggle.Toggle()}
            Click $config 'Проверить конфигурацию'
            Click $config 'Подтвердить' 180
            $watch=[Diagnostics.Stopwatch]::StartNew()
            $handled=0
            while(!(Test-Path (Join-Path $profile 'settings.json'))){
                $log=@(Get-Content (Join-Path $profile 'events.log'))
                $new=@($log | Select-Object -Skip $handled)
                $handled=$log.Count
                if($new -match 'Установка · Требуется установить'){Click $main 'Установить *'}
                elseif($new -match 'Установка · (?!Готово)'){
                    if($usedMirror){throw ($new -join ' ')}
                    Click $main 'Повторить через PyPI Tencent' 10
                    $usedMirror=$true
                }
                if($watch.Elapsed.TotalMinutes -gt 40){throw 'Installation timed out'}
                Start-Sleep -Seconds 2
            }
            Write-Output 'PASS installation'
        }
    }
    Click $main 'Настройки'
    $portField=Find-Control $main 'Порт HTTP' 30 $false ([Windows.Automation.ValuePattern]::Pattern)
    $pattern=$null
    if(!$portField.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern,[ref]$pattern)){
        $w=[Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
        $field=$w.FindFirst([Windows.Automation.TreeScope]::Descendants,(New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::ControlTypeProperty,[Windows.Automation.ControlType]::Edit)))
        $pattern=$field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    }
    $pattern.SetValue([string]$Port)
    $null=Find-Control $main 'Настройки сохранены' 12
    Close-Test
    if((Get-Content (Join-Path $profile 'settings.json') -Raw|ConvertFrom-Json).port -ne $Port){throw 'Settings did not persist'}
    Launch
    Click $main 'Система'
    if($Existing -or $Install -or $ResumeFolder){
        $journal=Join-Path $profile 'events.log'
        $offset=@(Get-Content $journal).Count
        Click $main 'Диагностика'
        $watch=[Diagnostics.Stopwatch]::StartNew()
        do {
            $entries=@(Get-Content $journal | Select-Object -Skip $offset)
            if($entries -match 'Диагностика · Готово'){break}
            if($watch.Elapsed.TotalSeconds -gt 180){throw ($entries -join ' ')}
            Start-Sleep -Milliseconds 500
        }while($true)
    }
    Click $main 'Сохранить отчёт'
    if(!(Test-Path (Join-Path $profile 'diagnostics.txt'))){Start-Sleep -Milliseconds 500}
    if(!(Test-Path (Join-Path $profile 'diagnostics.txt'))){throw 'Missing report'}
    if($Existing -or $Install -or $ResumeFolder){
        Click $main 'Обзор'
        Click $main 'Запустить'
        $null=Find-Control $main 'Открыть ComfyUI' 180
        $stats=Invoke-RestMethod "http://127.0.0.1:$Port/system_stats" -TimeoutSec 10
        if(!$stats.system){throw 'HTTP API unavailable'}
        Click $main 'Остановить'
        $null=Find-Control $main 'Запустить' 45
        Write-Output 'PASS server start, readiness, stop'
    }
    Write-Output 'PASS settings restart and report'
}finally{Close-Test}

