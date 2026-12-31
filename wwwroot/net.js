// «Сеть»: a check of the line, the DNS servers by the time they need here, and the network cards.
(()=>{
  const panel=$("#net"),status=$("#netStatus"),reload=$("#netReload"),check=$("#netCheck"),load=$("#netLoad"),apply=$("#netApply"),undo=$("#netUndo");
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  const ms=value=>(value<10?value.toFixed(1).replace(".",","):Math.round(value))+" мс";
  let state,chosen,checking=false,busy=""; // busy: the button that waits for its answer
  function ask(){if(busy||checking)return;wait(reload,true);post({type:"net"})}
  function start(button,message){busy=button;status.textContent="";post(message);render()}

  /* the check */
  function line(name,quiet,full){
    const row=node("tr"),told=l=>l?[l.lost===l.sent?"не отвечает":l.typical+" мс",l.lost===l.sent?"":"скачки до "+l.worst+" мс, потерь "+Math.round(l.lost*100/l.sent)+" %"]:["—",""];
    row.append(node("th",name));
    for(const l of full===undefined?[quiet]:[quiet,full]){const cell=node("td"),[big,small]=told(l);cell.append(node("b",big),node("small",small));row.append(cell)}
    return row;
  }
  function result(m){
    const out=$("#netResult");
    if(m.error)return out.replaceChildren(node("p",m.error,"netFinding bad"));
    const parts=m.findings.map(f=>{const p=node("p",f.text,"netFinding "+f.kind);if(f.advice)p.append(node("small",f.advice));return p});
    const table=node("table"),head=node("tr"),full=!!m.busyInternet;
    head.append(node("th"),node("th","В покое"));if(full)head.append(node("th","Под загрузкой, "+Math.round(m.speed)+" Мбит/с"));
    table.append(head,line("До роутера",m.router,full?m.busyRouter:undefined),line("До интернета",m.internet,full?m.busyInternet:undefined));
    if(m.note)parts.push(node("p",m.note,"diskNote"));
    out.replaceChildren(...parts,table);
  }
  check.onclick=()=>{checking=true;$("#netResult").replaceChildren(loading("Проверяю в покое…"));post({type:"netCheck",load:load.checked});render()};

  /* DNS */
  function server(row,fastest){
    const label=node("label","","toolRow"),pick=node("input"),text=node("div"),title=node("b",row.name);
    Object.assign(pick,{type:"radio",name:"netDns",value:row.id,checked:row.id===chosen,disabled:!!busy||!!state.dns.locked});
    pick.onchange=()=>{chosen=row.id;render()};
    if(row.id===state.dns.current)title.append(node("span","сейчас","netTag"));
    if(row===fastest)title.append(node("span","быстрее всех","netTag good"));
    text.append(title,node("small",[row.note,row.servers.join(", ")].filter(Boolean).join(" ")));
    label.append(pick,text,state.ready?node("output",row.ms==null?"не отвечает":ms(row.ms)):loading(""));
    return label;
  }
  function dns(){
    const d=state.dns,list=$("#netDns");
    $("#netDnsBar").hidden=!d;
    if(!d)return list.replaceChildren(node("p","Нет подключения к интернету.","diskNote"));
    // Two ms are no reason to leave the one in use.
    const fastest=state.ready?d.rows.filter(row=>row.ms!=null).sort((a,b)=>a.ms-b.ms-(a.id===d.current?2:0)+(b.id===d.current?2:0))[0]:null,row=d.rows.find(row=>row.id===chosen);
    list.replaceChildren(...d.rows.map(row=>server(row,fastest)));
    $("#netDnsText").textContent=d.locked||(chosen===d.current?"Подключение «"+d.link+"». Выберите DNS, чтобы сменить его.":state.ready&&row.ms==null?row.name+" здесь не отвечает, поставить его нельзя.":row.name+" ещё не применён.");
    apply.disabled=!!busy||checking||!!d.locked||!state.ready||chosen===d.current||row.ms==null;
    undo.hidden=!d.before;undo.disabled=!!busy||checking||!!d.locked;undo.title=d.before?"Было до Pulse: "+d.before:"";
  }
  const lost=()=>state.dns.encrypted?"\n\nСейчас запросы DNS шифруются. После смены шифрование, возможно, придётся включить заново в «Параметрах» Windows.":"";
  apply.onclick=()=>{
    const row=state.dns.rows.find(row=>row.id===chosen);
    if(confirm("Поставить DNS «"+row.name+"» для подключения «"+state.dns.link+"»?\n\n"+row.servers.join(", ")+lost()))start("dns",{type:"netDns",id:chosen});
  };
  undo.onclick=()=>{if(confirm("Вернуть DNS, который был до Pulse?\n\n"+state.dns.before))start("undo",{type:"netUndo"})};

  /* cards */
  function card(c){
    const row=node("div","","toolRow"),text=node("div"),title=node("b",c.card);
    if(c.main)title.append(node("span","интернет идёт здесь","netTag"));
    text.append(title,node("small",(c.wifi?"Wi‑Fi":"Кабель")+" · "+(c.up?(c.speed>=1000?String(Math.round(c.speed/100)/10).replace(".",",")+" Гбит/с":c.speed+" Мбит/с"):"не подключено")));
    if(c.up&&!c.wifi&&c.speed<=100)text.append(node("small","Кабель работает на низкой скорости. Если роутер гигабитный, замените кабель: обычно в нём повреждена одна из жил.","netWarn"));
    if(c.up&&c.wifi&&c.main)text.append(node("small","Для игр кабель надёжнее: у Wi‑Fi бывают скачки и потери."));
    row.append(text);
    if(c.saving!=null){
      const name=node("span","Энергосбережение"),toggle=node("button","","switch"+(c.saving?" on":""));
      name.id="netSaving"+c.id;toggle.setAttribute("role","switch");toggle.setAttribute("aria-checked",String(c.saving));toggle.setAttribute("aria-labelledby",name.id);
      toggle.disabled=!!busy||checking;
      toggle.onclick=()=>{
        const on=!c.saving;
        if(confirm((on?"Включить":"Выключить")+" энергосбережение карты «"+c.card+"»?\n\nКарта перезапустится"+(c.up?", связь по кабелю прервётся на несколько секунд.":".")))start("card",{type:"netSaving",id:c.id,on});
      };
      row.append(busy==="card"?loading("Перезапускаю…"):name,toggle);
    }
    return row;
  }
  function render(){
    check.disabled=checking||!!busy;load.disabled=checking;wait(check,checking);wait(apply,busy==="dns");wait(undo,busy==="undo");
    if(!state)return;
    dns();$("#netCards").replaceChildren(...state.cards.length?state.cards.map(card):[node("p","Сетевых карт не нашлось.","diskNote")]);
  }
  reload.onclick=ask;
  $('nav [data-page="net"]').addEventListener("click",ask);
  function receive(m){
    if(m.type==="netStep")$("#netResult").replaceChildren(loading(m.text));
    if(m.type==="netCheck"){checking=false;result(m);render()}
    if(m.type!=="net")return;
    if(m.report!=null){busy="";status.textContent=m.report}
    if(m.error){busy="";status.textContent=m.error;wait(reload,false);return}
    // The short answer brings no times yet: those of before stay until the new ones are here.
    if(!m.ready&&state?.ready&&m.dns&&state.dns){for(const row of m.dns.rows)row.ms=state.dns.rows.find(old=>old.id===row.id)?.ms;m.ready=m.dns.rows.every(row=>row.ms!==undefined);m.old=true}
    if(!chosen||m.report!=null||!m.dns?.rows.some(row=>row.id===chosen)||chosen===state?.dns?.current)chosen=m.dns?.current;
    state=m;if(m.ready&&!m.old)wait(reload,false);
    render();
  }
  if(window.chrome?.webview)window.chrome.webview.addEventListener("message",({data})=>receive(data));
  // A plain browser: an example.
  else{
    const row=(id,name,note,servers,ms)=>({id,name,note,servers:servers.split(" "),ms});
    receive({type:"net",ready:true,dns:{link:"Wi-Fi",current:"own",before:"автоматически",locked:null,encrypted:false,rows:[row("auto","Автоматически","От роутера или провайдера.","192.168.1.1",6.2),row("own","Свой","Настроен не в Pulse.","10.0.0.1 9.9.9.9",12.4),
      row("cloudflare","Cloudflare","Не хранит, кто что открывал.","1.1.1.1 1.0.0.1",72),row("google","Google","","8.8.8.8 8.8.4.4",71.6),row("quad9","Quad9","Не открывает известные опасные сайты.","9.9.9.9 149.112.112.112",3.4),row("yandex","Яндекс","","77.88.8.8 77.88.8.1",null)]},
      cards:[{id:"1",card:"Intel(R) Wi-Fi 6E AX211 160MHz",wifi:true,up:true,speed:980,main:true,saving:null},{id:"2",card:"Intel(R) Ethernet Controller I226-V",wifi:false,up:true,speed:100,main:false,saving:true},{id:"3",card:"Realtek PCIe GbE",wifi:false,up:false,speed:0,main:false,saving:false}]});
    const l=(lost,typical,worst)=>({sent:98,lost,typical,worst});
    check.onclick=()=>receive({type:"netCheck",router:l(0,2,9),internet:l(1,69,78),busyRouter:l(0,6,24),busyInternet:l(3,184,310),speed:312,note:"",findings:[
      {kind:"warn",text:"Когда идёт загрузка, пинг растёт с 69 до 184 мс: канал забит.",advice:"Во время игры ставьте загрузки на паузу или ограничьте им скорость. В роутере поможет функция SQM или QoS."},
      {kind:"ok",text:"Из 69 мс пинга до роутера уходит 2. Остальное — дорога у провайдера и дальше, настройками Windows её не сократить.",advice:""}]});
  }
})();
