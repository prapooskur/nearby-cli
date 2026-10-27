#!/usr/bin/env python3
"""Unix PTY smoke test for the actual send/receive TUIs and file browser.

Run `cargo build --locked` first. Uses Python's standard library and localhost;
creates temporary fixtures, compares displayed PINs and received bytes, then
checks both processes restore their terminal state. This is not an Android test.
"""
import os, pty, fcntl, termios, struct, tempfile, pathlib, socket, re, time, select, subprocess, hashlib
binary = pathlib.Path(__file__).resolve().parents[1] / 'target/debug/nby'
if not binary.exists():
    raise SystemExit('Build the debug binary first: cargo build --locked')
ansi = re.compile(r'\x1b\[[0-?]*[ -/]*[@-~]|[^\x1b]')
def screen(data):
    # Reconstruct Ratatui's cursor-positioned diff output for this ASCII fixture.
    rows=[[' ']*110 for _ in range(32)]; y=x=0
    for token in ansi.findall(data.decode('utf-8','replace')):
        if token.startswith('\x1b['):
            command=token[-1]; params=token[2:-1]
            if command in ('H','f'):
                values=[int(v or '1') for v in params.split(';')]
                y=max(0,min(31,values[0]-1));x=max(0,min(109,(values[1] if len(values)>1 else 1)-1))
            elif command=='J' and params in ('2','3'):rows=[[' ']*110 for _ in range(32)]
            elif command=='K':rows[y][x:]=[' ']*(110-x)
            continue
        if token=='\r':x=0
        elif token=='\n':y=min(31,y+1)
        elif token.isprintable():
            rows[y][x]=token;x=min(109,x+1)
    return '\n'.join(''.join(row) for row in rows)
class Tui:
    def __init__(self,args,cwd):
        self.master,self.slave=pty.openpty()
        fcntl.ioctl(self.slave,termios.TIOCSWINSZ,struct.pack('HHHH',32,110,0,0))
        self.before=termios.tcgetattr(self.slave)
        self.process=subprocess.Popen([str(binary),*args],cwd=cwd,stdin=self.slave,stdout=self.slave,stderr=self.slave,env=dict(os.environ,TERM='xterm-256color'))
        self.data=b''
    def poll(self):
        while select.select([self.master],[],[],0)[0]:
            try: self.data+=os.read(self.master,65536)
            except OSError:break
        return screen(self.data)
    def key(self,data):os.write(self.master,data)
    def close(self):
        if self.process.poll() is None:
            self.key(b'\x03')
            try:self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:self.process.terminate();self.process.wait(timeout=3)
        self.poll()
        assert self.process.returncode==0,(self.process.returncode,self.poll()[-1000:])
        assert termios.tcgetattr(self.slave)==self.before,'terminal state not restored'
        os.close(self.master);os.close(self.slave)
def wait(predicate,tuis,seconds=10):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        texts=[t.poll() for t in tuis]
        if predicate(texts):return texts
        if any(t.process.poll() is not None for t in tuis):raise RuntimeError(texts)
        time.sleep(.03)
    raise TimeoutError([t.poll()[-1800:] for t in tuis])
with tempfile.TemporaryDirectory(prefix='nby-tui-') as tmp:
    root=pathlib.Path(tmp);source=root/'source';source.mkdir();dest=root/'received'
    expected=bytes(i%251 for i in range(190003))
    (source/'alpha.bin').write_bytes(expected);(source/'empty.txt').write_bytes(b'')
    with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
    receiver=Tui(['--receive','--listen',f'127.0.0.1:{port}','--receive-dir',str(dest),'--name','Receiver test'],root)
    sender=None
    try:
        wait(lambda out:'Listening' in out[0],[receiver])
        sender=Tui(['--connect',f'127.0.0.1:{port}','--name','Sender test'],source)
        wait(lambda out:'SEND' in out[0],[sender])
        sender.key(b'b');wait(lambda out:'Filebrowser' in out[0].replace(' ',''),[sender])
        sender.key(b' \x1b[B ')
        time.sleep(.3);sender.key(b'\x1b');time.sleep(.3);sender.key(b'\r')
        texts=wait(lambda out:all(re.search(r'PIN\s*(\d{4})',x) for x in out),[sender,receiver])
        pins=[re.findall(r'PIN\s*(\d{4})',x)[-1] for x in texts]
        assert pins[0]==pins[1],pins
        sender.key(b'y');receiver.key(b'y')
        wait(lambda out:'Sent' in out[0] and 'Received' in out[1],[sender,receiver])
        assert (dest/'alpha.bin').read_bytes()==expected
        assert (dest/'empty.txt').read_bytes()==b''
        receiver.key(b'r');wait(lambda out:'Sendmode' in out[0].replace(' ',''),[receiver])
        print('PASS: file browser selected two files; PINs matched; both TUIs completed; bytes and empty file verified; receive mode switched off.')
        print('Received SHA256:',hashlib.sha256(expected).hexdigest())
    finally:
        if sender:sender.close()
        receiver.close()
    print('PASS: both TUIs exited and restored terminal settings.')
