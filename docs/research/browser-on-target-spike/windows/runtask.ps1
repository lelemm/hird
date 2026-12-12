param([string]$phase)
New-Item -ItemType Directory -Force C:\spike\out | Out-Null
icacls C:\spike\out /grant "hirdspike:(OI)(CI)M" /Q | Out-Null
$name = "hirdspike-$phase"
Unregister-ScheduledTask -TaskName $name -Confirm:$false -EA SilentlyContinue
$a = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument "/c C:\spike\node-v22.23.0-win-x64\node.exe C:\spike\sess.mjs $phase >> C:\spike\out\sess-$phase.log 2>&1" -WorkingDirectory 'C:\spike'
$p = New-ScheduledTaskPrincipal -UserId 'hirdspike' -LogonType Interactive -RunLevel Limited
Register-ScheduledTask -TaskName $name -Action $a -Principal $p -Force | Out-Null
Start-ScheduledTask -TaskName $name
Start-Sleep 2
(Get-ScheduledTask -TaskName $name).State
