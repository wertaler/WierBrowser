"""Сквозной тест WierBrowser на настоящем бинарнике: Xvfb + openbox + xdotool."""
import http.server, json, os, re, subprocess as sp, threading, time, tempfile
ROOT=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN=os.path.join(ROOT,'target','debug','wierbrowser')
OUT=os.path.join(ROOT,'target','e2e'); os.makedirs(OUT,exist_ok=True)
hits=[]
class S(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_GET(self):
        hits.append(self.path)
        name=self.path.strip('/').removesuffix('.html')
        body=''
        if name=='blank-link':
            body='<a href="/popup.html" target="_blank" style="display:block;height:300px;background:#dde6ff">новая вкладка</a>'
        b=f'<!doctype html><meta charset=utf-8><title>{name}</title><body style="margin:0">{body}<h1>{name}</h1>'.encode()
        self.send_response(200)
        self.send_header('Content-Type','text/html; charset=utf-8'); self.send_header('Cache-Control','no-store')
        self.send_header('Content-Length',str(len(b))); self.end_headers(); self.wfile.write(b)
srv=http.server.ThreadingHTTPServer(('127.0.0.1',8000),S)
threading.Thread(target=srv.serve_forever,daemon=True).start()
wm=sp.Popen(['openbox'],stdout=sp.DEVNULL,stderr=sp.DEVNULL); time.sleep(2)
data=tempfile.mkdtemp(dir=OUT)
env={**os.environ,'WIER_DATA_DIR':data,'NO_PROXY':'127.0.0.1','no_proxy':'127.0.0.1'}
def x(*a): return sp.run(['xdotool',*a],capture_output=True,text=True).stdout.strip()
p=wid=None
def start():
    global p,wid
    p=sp.Popen([BIN],env=env,stdout=open(OUT+'/app.log','a'),stderr=sp.STDOUT)
    for _ in range(60):
        ids=x('search','--onlyvisible','--pid',str(p.pid)).split() or x('search','--onlyvisible','--name','WierBrowser').split()
        if ids: wid=ids[0]; time.sleep(4); return
        time.sleep(.5)
    raise SystemExit('окно не появилось')
def close():
    sp.run(['wmctrl','-c','WierBrowser']); p.wait(30); time.sleep(1)
def kill():
    p.kill(); p.wait(); time.sleep(1)
def title(): return x('getwindowname',wid)
bad=total=0
def ok(name,cond,detail=''):
    global bad,total; total+=1; bad+=not cond
    print('  OK  ' if cond else '  FAIL',name,'' if cond else f'| {detail}',flush=True)
def check(name,want,t=25):
    end=time.time()+t
    while time.time()<end:
        if title()==want: break
        time.sleep(.3)
    ok(name,title()==want,f'заголовок: {title()!r}, ждали {want!r}')
def T(n): return f'{n} — WierBrowser'
def click(px,py,b='1'):
    x('mousemove','--window',wid,str(px),str(py)); time.sleep(.7); x('click',b); time.sleep(.7)
def key(k): x('key','--clearmodifiers',k); time.sleep(.6)
def go(name):
    key('ctrl+l'); time.sleep(.6)
    x('type','--delay','60',f'127.0.0.1:8000/{name}.html'); time.sleep(.6); key('Return')
    check(f'открыть {name}',T(name)); time.sleep(.8)
def session(): return json.load(open(data+'/Session/session.json'))
def settings():
    try: return json.load(open(data+'/settings.json'))
    except FileNotFoundError: return {'side':'Top','pinned':True}
def drag(a,b):
    x('mousemove','--window',wid,str(a[0]),str(a[1])); time.sleep(.7); x('mousedown','1'); time.sleep(.5)
    for i in range(1,13):
        x('mousemove','--window',wid,str(int(a[0]+(b[0]-a[0])*i/12)),str(int(a[1]+(b[1]-a[1])*i/12))); time.sleep(.2)
    time.sleep(.6); x('mouseup','1'); time.sleep(2.5)
def shot(n): sp.run(['import','-window','root',f'{OUT}/{n}.png'])
try:
    print('Тест C: вкладки и независимая история')
    start()
    go('one-a'); go('one-b')
    key('ctrl+t'); time.sleep(3)
    go('two-c'); go('two-d')
    key('alt+Left');  check('назад во второй вкладке',T('two-c'))
    key('ctrl+Tab');  check('первая вкладка не затронута',T('one-b'))
    key('alt+Left');  check('назад в первой вкладке',T('one-a'))
    key('ctrl+Tab');  check('вторая осталась на своём месте',T('two-c'))
    key('alt+Right'); check('вперёд во второй',T('two-d'))
    go('blank-link')
    click(400,84+150); check('target=_blank открыл новую вкладку',T('popup'))
    time.sleep(2.5); ok('вкладок стало три',len(session()['tabs'])==3,session())
    key('ctrl+w'); check('Ctrl+W закрыл её',T('blank-link'))
    time.sleep(2.5); ok('вкладок снова две',len(session()['tabs'])==2,session())

    print('WierDock: четыре стороны')
    drag((16,20),(10,500))
    ok('закреплённая панель не двигается',settings()['side']=='Top',settings())
    click(900,20,'3'); time.sleep(1); click(964,37); time.sleep(2.5)
    ok('ПКМ → «Открепить панель»',settings()['pinned'] is False,settings())
    drag((16,20),(10,500));   ok('панель слева',settings()['side']=='Left',settings()); shot('dock-left')
    drag((16,64),(1192,450)); ok('панель справа',settings()['side']=='Right',settings()); shot('dock-right')
    drag((996,64),(600,792)); ok('панель снизу',settings()['side']=='Bottom',settings()); shot('dock-bottom')
    drag((16,780),(600,4));   ok('панель сверху',settings()['side']=='Top',settings())
    drag((16,20),(10,500));   ok('снова слева',settings()['side']=='Left',settings())
    close(); start()
    ok('положение пережило перезапуск',settings()['side']=='Left')
    check('обычный перезапуск: вкладки вернулись без вопросов',T('blank-link'))
    close()

    print('Тест D: kill -9 с десятью вкладками')
    import shutil
    for n in os.listdir(data):
        q=os.path.join(data,n); shutil.rmtree(q) if os.path.isdir(q) else os.remove(q)
    start()
    for i in range(10):
        if i: key('ctrl+t'); time.sleep(2.5)
        go(f'p{i}-1'); go(f'p{i}-2')
    time.sleep(4)
    before=session()
    ok('до сбоя сохранено 10 вкладок',len(before['tabs'])==10,len(before['tabs']))
    kill()
    ok('метка: завершение было нечистым',open(data+'/Session/shutdown-state').read()=='running')
    n=len(hits); start(); shot('recovery')
    time.sleep(3)
    ok('пока висит вопрос, сессия на диске не тронута',session()==before)
    click(468,416)
    check('«Восстановить»: активная вкладка на месте',T('p9-2'))
    time.sleep(3)
    loaded=[h for h in hits[n:] if h.startswith('/p')]
    ok('загружена только активная вкладка, остальные ленивые',set(loaded)=={'/p9-2.html'},loaded)
    after=session()
    strip=lambda s:[[u for u in t['history'] if u!='about:blank'] for t in s['tabs']]
    ok('все 10 вкладок и история каждой совпадают',strip(after)==strip(before),(strip(before),strip(after)))
    key('alt+Left');  check('Назад работает после сбоя',T('p9-1'))
    time.sleep(1.5)
    key('alt+Right'); check('Вперёд работает после сбоя',T('p9-2'))
    for i in range(10):
        key('ctrl+Tab'); check(f'вкладка {i+1} из 10 открывается',T(f'p{i}-2'))
    time.sleep(3)

    print('Повреждённый файл сессии')
    close()
    open(data+'/Session/session.json','w').write('{ "tabs": [ {"id": 1, "tit')
    start(); time.sleep(3)
    ok('поднялись из резервной копии, 10 вкладок',len(session()['tabs'])==10)
    close()

    print('«Начать заново»')
    start(); kill(); start()
    click(576,416); time.sleep(3)
    ok('после «Начать заново» одна пустая вкладка',len(session()['tabs'])==1,session())

    print('Крестик на неактивной вкладке')
    go('x-first'); key('ctrl+t'); time.sleep(3); go('x-second'); time.sleep(2.5); shot('two-tabs')
    click(214,22); time.sleep(2.5)
    check('активная вкладка не изменилась',T('x-second'))
    ok('закрылась именно первая',[x_['title'] for x_ in session()['tabs']]==['x-second'],session())
    close()

    print('Тест H: сеть в простое (strace, 40 секунд, пустая вкладка)')
    trace=OUT+'/connect.txt'
    sp_=sp.Popen(['timeout','-s','KILL','40','strace','-f','-e','trace=connect','-o',trace,BIN],
                 env={**env,'WIER_DATA_DIR':tempfile.mkdtemp(dir=OUT)},stdout=sp.DEVNULL,stderr=sp.DEVNULL)
    sp_.wait(); tr=open(trace).read()
    ok('трассировка записана',len(tr)>0)
    inet=[l for l in tr.splitlines() if re.search(r'AF_INET6?\b',l)]
    ok('ни одного сетевого соединения, включая DNS',not inet,inet[:10])
finally:
    if p and p.poll() is None: p.kill()
    wm.kill()
print(f'\nитого: {total-bad}/{total}, провалов: {bad}')
