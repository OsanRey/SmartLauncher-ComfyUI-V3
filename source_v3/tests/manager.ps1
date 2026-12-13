param([string]$Executable, [string]$TestRoot, [string]$ComfyFixture,[string]$Helpers=(Join-Path $PSScriptRoot 'revision.ps1'),[switch]$ReuseFixture)
$helpers=Get-Content -Raw -Encoding UTF8 $Helpers
$helpers=$helpers.Substring(0,$helpers.IndexOf('$first=$null;')).Replace('param([string]$Executable, [string]$TestRoot)','')
. ([scriptblock]::Create($(if($ReuseFixture){
    $helpers.Substring($helpers.IndexOf('function Git('))
}else{$helpers})))
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$base=(Resolve-Path -LiteralPath $TestRoot).Path
$one=Join-Path $base 'Экземпляр A'
$install=Join-Path $base 'Comfy fixture'
if($ReuseFixture){Copy-Item -LiteralPath $Executable -Destination (Join-Path $one 'SmartLauncher3.exe') -Force}
if(!$ReuseFixture){
    $source=(Resolve-Path -LiteralPath $ComfyFixture).Path
    & robocopy.exe $source $install /E /XJ /R:1 /W:1 /NFL /NDL /NJH /NJS /NP /XD .smart-launcher-v3 /XF SmartLauncher3.exe
    if($LASTEXITCODE -ge 8){throw "Fixture copy failed ($LASTEXITCODE)"}
}
$python=Join-Path $install 'venv\Scripts\python.exe'
& $python -I -m pip uninstall -y comfyui-manager
if($LASTEXITCODE -ne 0){throw 'Could not prepare Manager-free fixture'}
SetProfile $one $install 18453
$profile=Join-Path $one '.smart-launcher-v3\settings.json'
$proc=$null
$api='http://127.0.0.1:18453'
function Has-Status($pattern){@(Nodes $proc | Where-Object {$_.Current.Name -match $pattern}).Count -gt 0}
$startLine=if(Test-Path (Journal $one)){@(Get-Content (Journal $one) -Encoding UTF8).Count}else{0}
function Has-Event($pattern){(Get-Content (Journal $one) -Encoding UTF8 | Select-Object -Skip $startLine) -match $pattern}
try{
    $proc=Open $one
    Click $proc 'Обзор'
    Click $proc 'Подключить'
    Until {Has-Event 'Подключение · Готово'} 90
    Click $proc 'Настройки'
    Until {Has-Status 'Пакет Manager отсутствует'}
    Click $proc 'Проверить Manager'
    Until {Has-Event 'Проверка Manager · Готово'} 90
    Click $proc 'Подключить Manager'
    Until {Has-Event 'Подключение Manager · Готово'} 400
    Until {Has-Status 'Manager [0-9.]+ доступен'}
    if(!(Get-Content -LiteralPath $profile -Raw -Encoding UTF8 | ConvertFrom-Json).manager_enabled){throw 'Manager preference was not saved'}
    Close $proc
    $proc=Open $one
    Click $proc 'Запустить'
    Until {try{(Invoke-WebRequest -UseBasicParsing "$api/v2/manager/version" -TimeoutSec 2).StatusCode -eq 200}catch{$false}} 150
    $online=Invoke-RestMethod "$api/v2/manager/version" -TimeoutSec 2
    $mode=Invoke-RestMethod "$api/v2/manager/is_legacy_manager_ui" -TimeoutSec 2
    if($mode.is_legacy_manager_ui){throw 'Expected the new Manager UI'}
    Write-Host "PASS official Manager endpoint enabled: $online"
    Click $proc 'Остановить'
    Until {Has-Event 'Сервер · Остановлен'} 30
    Click $proc 'Настройки'
    Until {Has-Status '^Запускать ComfyUI Manager$'}
    $control=@(Nodes $proc | Where-Object {$_.Current.Name -eq 'Запускать ComfyUI Manager'})[0]
    $toggle=$control.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    if($toggle.Current.ToggleState -ne [Windows.Automation.ToggleState]::On){throw 'Checkbox was not restored'}
    $toggle.Toggle()
    Until {$toggle.Current.ToggleState -eq [Windows.Automation.ToggleState]::Off}
    Click $proc 'Сохранить'
    Until {!(Get-Content -LiteralPath $profile -Raw -Encoding UTF8 | ConvertFrom-Json).manager_enabled}
    Close $proc
    $proc=Open $one
    Click $proc 'Запустить'
    Until {try{(Invoke-RestMethod "$api/system_stats" -TimeoutSec 2).system.comfyui_version}catch{$null}} 150
    try {
        $endpoint=Invoke-WebRequest -UseBasicParsing "$api/v2/manager/version" -TimeoutSec 2
        throw "Manager endpoint stayed enabled: $($endpoint.StatusCode)"
    } catch [Net.WebException] {
        if([int]$_.Exception.Response.StatusCode -ne 404){throw}
    }
    Click $proc 'Остановить'
    $package=& $python -I -m pip show comfyui-manager
    if($LASTEXITCODE -ne 0 -or !($package -match 'Version:')){throw 'Disabling Manager removed the package'}
    Write-Host 'PASS disabled after restart, Manager endpoint returned 404, package retained'
}catch{
    if($proc -and !$proc.HasExited){
        Nodes $proc | ForEach-Object { if($_.Current.Name){"$($_.Current.Name) enabled=$($_.Current.IsEnabled)"} }
    }
    throw
}finally{Close $proc}
