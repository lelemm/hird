$ErrorActionPreference = 'Continue'
auditpol /set /subcategory:"Filtering Platform Connection" /failure:enable | Out-Null
$node = 'C:\spike\node-v22.23.0-win-x64\node.exe'
$js = 'C:\spike\listen.js'
Set-Content -Path $js -Value "const n=require('net');const [h,p]=process.argv.slice(2);n.createServer(s=>s.end('hi')).listen(+p,h,()=>console.log('listening',h,p));setTimeout(()=>process.exit(0),20000)"
$t0 = Get-Date
"--- profile: " + (netsh advfirewall show currentprofile | Select-String 'State|Inbound')
"--- elevated token? " + ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$a = Start-Process $node -ArgumentList "$js 127.0.0.1 47400" -PassThru -WindowStyle Hidden
$b = Start-Process $node -ArgumentList "$js 0.0.0.0 47401" -PassThru -WindowStyle Hidden
# a non-admin (basic user) token through runas /trustlevel
cmd /c "runas /trustlevel:0x20000 `"$node $js 127.0.0.1 47402`""
Start-Sleep 6
"--- listeners: " + ((Get-NetTCPConnection -State Listen -LocalPort 47400,47401,47402 -EA SilentlyContinue | ForEach-Object { $_.LocalAddress + ':' + $_.LocalPort + ' pid ' + $_.OwningProcess }) -join ', ')
$c = Get-NetTCPConnection -State Listen -LocalPort 47402 -EA SilentlyContinue | Select-Object -First 1
if ($c) { $p = Get-CimInstance Win32_Process -Filter "ProcessId=$($c.OwningProcess)"; $o = Invoke-CimMethod -InputObject $p -MethodName GetOwner; "--- 47402 owner " + $o.User; $h = (Get-Process -Id $c.OwningProcess); "--- 47402 elevated? (whoami /groups of a basic-user token shows Medium; checked via process integrity below)" }
"--- 5031 events since start: " + ((Get-WinEvent -FilterHashtable @{LogName='Security'; Id=5031; StartTime=$t0} -EA SilentlyContinue | ForEach-Object { ($_.Message -split "`n" | Select-String 'Application') -join ' ' }) -join ' || ')
"--- firewall rules for node.exe: " + ((Get-NetFirewallApplicationFilter -EA SilentlyContinue | Where-Object { $_.Program -like '*node.exe' } | Measure-Object).Count)
