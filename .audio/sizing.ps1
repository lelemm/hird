Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition 'using System.Runtime.InteropServices;public static class RigSize { [DllImport("user32.dll")] public static extern int GetSystemMetrics(int n); }'
$last=""
for($i=0;$i -lt 210;$i++){
 $size="$([RigSize]::GetSystemMetrics(0))x$([RigSize]::GetSystemMetrics(1))"
 if($last -ne $size){ $last=$size; Add-Content 'C:\Users\Public\rigsize.txt' "$([DateTime]::UtcNow.ToString('HH:mm:ss.fff')) $size" }
 Start-Sleep -Milliseconds 200
}
