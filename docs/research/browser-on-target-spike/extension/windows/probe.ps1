param([string]$bind)
$p = Start-Process wsl.exe -ArgumentList "-d spike -- node -e `"require('net').createServer(s=>s.end('hi')).listen(47330,'$bind',()=>console.log('up'));setTimeout(()=>process.exit(0),40000)`"" -WindowStyle Hidden -PassThru
foreach ($s in 3,6,10,15,20) { Start-Sleep -Seconds ($s - ($prev | ForEach-Object { $_ })); $prev = $s
  $ok4 = (Test-NetConnection 127.0.0.1 -Port 47330 -WarningAction SilentlyContinue).TcpTestSucceeded
  "t=${s}s wsl binds $bind -> Windows 127.0.0.1:47330 reachable=$ok4  relay listeners: " + ((Get-NetTCPConnection -State Listen -LocalPort 47330 -EA SilentlyContinue | ForEach-Object { $_.LocalAddress + ' pid ' + $_.OwningProcess + ' ' + (Get-Process -Id $_.OwningProcess).Name }) -join ', ')
  if ($ok4) { break } }
Stop-Process -Id $p.Id -Force -EA SilentlyContinue
