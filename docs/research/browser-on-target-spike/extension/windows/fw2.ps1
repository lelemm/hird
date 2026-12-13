$node = 'C:\spike\node-v22.23.0-win-x64\node.exe'; $js = 'C:\spike\listen.js'
function count($t) { (Get-WinEvent -FilterHashtable @{LogName='Security'; Id=5031; StartTime=$t} -EA SilentlyContinue | Measure-Object).Count }
foreach ($case in @(@('127.0.0.1','47410','elevated'), @('::1','47411','elevated'), @('127.0.0.1','47412','basic user (runas /trustlevel:0x20000)'), @('0.0.0.0','47413','elevated'))) {
  $t = Get-Date; Start-Sleep 1
  if ($case[2] -like 'basic*') { cmd /c "runas /trustlevel:0x20000 `"$node $js $($case[0]) $($case[1])`"" } else { Start-Process $node -ArgumentList "$js $($case[0]) $($case[1])" -WindowStyle Hidden | Out-Null }
  Start-Sleep 5
  $l = Get-NetTCPConnection -State Listen -LocalPort $case[1] -EA SilentlyContinue | Select-Object -First 1
  $il = if ($l) { (Get-Process -Id $l.OwningProcess -IncludeUserName -EA SilentlyContinue).UserName } else { '-' }
  "{0,-10} {1,-40} listening={2} 5031-events={3}" -f $case[0], $case[2], [bool]$l, (count $t)
}
# integrity level of the basic-user process
$l = Get-NetTCPConnection -State Listen -LocalPort 47412 -EA SilentlyContinue | Select-Object -First 1
if ($l) { "basic-user process token: " + ((whoami /all) -match 'Mandatory Label' | Select-Object -First 1) + " (this is the SSH shell's; see below)"; & cmd /c "C:\Windows\System32\icacls.exe C:\spike >nul" ; }
