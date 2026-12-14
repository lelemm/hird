$ErrorActionPreference='Stop'
try {
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$s=[IO.File]::ReadAllText('C:\Users\Public\hird-mark.ps1')
$c=$s.Substring($s.IndexOf("using System;"),$s.IndexOf("'@")-$s.IndexOf("using System;"))
Add-Type -ReferencedAssemblies System.Drawing,System.Windows.Forms -TypeDefinition $c
[System.Windows.Forms.Application]::Run([Flash]::new())
} catch { $_.Exception.Message | Set-Content 'C:\Users\Public\hird-mark-error.txt' }
