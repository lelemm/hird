Set-Content -Path "$env:USERPROFILE\.wslconfig" -Value "[wsl2]`r`nnetworkingMode=mirrored"
wsl --shutdown; Start-Sleep 3
wsl -d spike -- ip -4 -o addr
wsl -d spike -- node /mnt/c/spike/wsltest.mjs chrome C
Remove-Item "$env:USERPROFILE\.wslconfig"; wsl --shutdown
"wslconfig removed: " + -not (Test-Path "$env:USERPROFILE\.wslconfig")
