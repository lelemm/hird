param([string]$bind, [string]$extId, [string]$tag)
Get-Process msedge -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue; Start-Sleep 2
$log = "C:\spike\e2e-$tag.log"; Remove-Item $log -EA SilentlyContinue
if ($tag -like "native*") { $h = Start-Process cmd.exe -ArgumentList "/c C:\spike\node-v22.23.0-win-x64\node.exe C:\spike\nathirdd.mjs $bind $extId 60000 > $log 2>&1" -WindowStyle Hidden -PassThru } else { $h = Start-Process wsl.exe -ArgumentList "-d spike -- sh -c `"node /mnt/c/spike/wslhirdd.mjs $bind $extId 60000 > /mnt/c/spike/e2e-$tag.log 2>&1`"" -WindowStyle Hidden -PassThru }
Start-Sleep 4
$t = Get-Date
$e = Start-Process 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe' -ArgumentList '--no-first-run','--no-default-browser-check','"--user-data-dir=C:\spike\profiles\Edge\User Data"','--load-extension=C:\spike\extws','about:blank' -PassThru
for ($i = 0; $i -lt 75; $i++) { Start-Sleep 1; if ((Get-Content $log -EA SilentlyContinue) -match '"host"') { break } }
"edge started +" + [int]((Get-Date) - $t).TotalSeconds + "s; msedge processes: " + (Get-Process msedge -EA SilentlyContinue | Measure-Object).Count
Get-Content $log -EA SilentlyContinue
Get-Process msedge -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Stop-Process -Id $h.Id -Force -EA SilentlyContinue
