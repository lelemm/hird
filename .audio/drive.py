import os,subprocess as s,base64,secrets,sys
pw='Ab2!'+secrets.token_hex(14)
cmd='powershell -NoProfile -EncodedCommand '+base64.b64encode(open('.audio/setup.ps1').read().encode('utf-16le')).decode()
s.run(['.audio/vm',cmd],input=(pw+'\n').encode(),check=True)
while True:
 print("ready",flush=True)
 line=sys.stdin.readline()
 if not line:break
 s.run(['bash','-c',line],env=dict(os.environ,HIRD_RDP_PASSWORD=pw))
