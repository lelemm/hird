$ErrorActionPreference='Stop'
Set-ItemProperty 'HKLM:\System\CurrentControlSet\Control\Terminal Server' -Name fDenyTSConnections -Value 0
Enable-NetFirewallRule -Name RemoteDesktop-UserMode-In-TCP
Start-Service TermService
$pass=ConvertTo-SecureString ([Console]::ReadLine()) -AsPlainText -Force
New-LocalUser -Name HirdAudio -Password $pass | Out-Null
Add-LocalGroupMember -SID S-1-5-32-555 -Member HirdAudio
Get-Service TermService
