// «Для разработчиков»: the languages of this PC, another version of them through winget, and the environment variables.
(()=>{
  const panel=$("#dev"),status=$("#devStatus"),filter=$("#devFilter"),reload=$("#devReload");
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  // Only of these one version is the main one. The .NET SDK picks a version for every project by itself.
  const SWITCHES=["node","python","java"];
  const TERMS="Pulse сделает это через winget, он входит в Windows. winget скачает установщик по адресу автора и сверит контрольную сумму. Нажимая «ОК», вы принимаете лицензию программы.";
  let state,back=false,busy="",updating=false; // busy: the tool that is being changed
  const chosen={}; // the line picked in the list of a tool
  function ask(){if(busy)return;wait(reload,true);if(!state)status.replaceChildren(loading("Смотрю, что установлено…"));post({type:"dev"})}
  function start(tool,type,more,question){
    if(question&&!confirm(question+"\n\n"+TERMS))return;
    busy=tool.id;updating=type==="devUpgrade";status.textContent="";
    post({type,tool:tool.id,name:tool.name,...more});render();
  }
  function button(label,cls,working,action){
    const b=node("button",label,cls);b.disabled=!!busy;wait(b,working);b.onclick=action;return b;
  }
  function row(tool){
    const line=node("div","","toolRow"),text=node("div"),title=node("b",tool.name),now=tool.versions.find(v=>v.on),rest=tool.versions.filter(v=>v!==now),mine=busy===tool.id;
    if(now)title.append(node("span",now.version,"devVersion"));
    text.append(title,node("small",now?now.home:tool.other?"Терминал берёт команду из "+tool.other+". Версии там меняет другая программа.":rest.length?"Есть на диске, но терминал её не видит: папки нет в PATH.":"Не установлено"));
    if(rest.length)text.append(node("small",(now?"Есть ещё: ":"На диске: ")+rest.map(v=>v.version).join(", ")));
    if(tool.id==="rust"&&now)text.append(node("small","Обновляется командой rustup update."));
    line.append(text);
    const lines=[...new Map([...tool.versions.map(v=>[v.line,v.version]),...tool.lines.map(l=>[l.line,l.version])])].map(([line,version])=>({line,version,here:tool.versions.some(v=>v.line===line)}))
      .sort((a,b)=>b.line.localeCompare(a.line,"en",{numeric:true}));
    if(tool.lines.length&&(SWITCHES.includes(tool.id)||!tool.versions.length)){
      const select=node("select","","inp"),go=button(tool.versions.length?"Сменить":"Установить","ghost",mine&&!updating,()=>{
        const to=lines.find(l=>l.line===select.value);
        start(tool,"devTake",{line:to.line},to.here?"":"Установить "+tool.name+" "+to.version+"?"+(!now?"":tool.alone?
          "\n\nУстановщик "+tool.name+" держит на компьютере одну версию: "+now.version+" заменится на "+to.version+". Глобальные пакеты npm останутся, но некоторые, возможно, придётся поставить заново.":
          "\n\n"+now.version+" останется на диске, к ней можно вернуться."));
      });
      for(const l of lines)select.add(new Option((l.line||"последняя")+(l.here?" · установлена":" · "+l.version),l.line));
      select.value=chosen[tool.id]??now?.line??lines[0].line;
      if(select.selectedIndex<0)select.selectedIndex=0;
      select.disabled=!!busy;select.setAttribute("aria-label","Версия "+tool.name);go.setAttribute("aria-label",go.textContent+" · "+tool.name);
      const same=()=>{go.disabled=!!busy||select.value===now?.line};
      select.onchange=()=>{chosen[tool.id]=select.value;same()};same();
      line.append(select,go);
    }
    if(tool.updates.length){
      const list=tool.updates.map(u=>u.version+" → "+u.available).join(", ");
      const up=button(tool.updates.length>1?"Обновить · "+tool.updates.length:"Обновить до "+tool.updates[0].available,"primary",mine&&updating,()=>start(tool,"devUpgrade",{},"Обновить "+tool.name+"?\n\n"+list+"\n\nЗакройте программы, которые им пользуются."));
      up.title=list;line.append(up);
    }
    return line;
  }
  function variable(v){
    const line=node("div","","devVariable");
    line.append(node("b",v.name));
    for(const folder of v.folders||[{path:v.value}]){
      const code=node("code",folder.path);
      if(folder.missing)code.append(node("span","папки нет","tag"));
      line.append(code);
    }
    return line;
  }
  function render(){
    if(!state)return;
    $("#devList").replaceChildren(...state.tools.map(row));
    const query=filter.value.trim().toLowerCase();
    for(const [id,list] of [["#devMine",state.variables.mine],["#devWindows",state.variables.windows]]){
      const found=list.filter(v=>(v.name+" "+v.value).toLowerCase().includes(query));
      $(id).replaceChildren(...found.length?found.map(variable):[node("p","Ничего не найдено","diskNote")]);
    }
  }
  $("#devTabs").onclick=e=>{
    if(!e.target.dataset.view)return;
    for(const b of $("#devTabs").children){
      const on=b===e.target;
      b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on));$("#"+b.dataset.view).hidden=!on;
    }
  };
  filter.oninput=render;reload.onclick=ask;
  $("#devEdit").onclick=()=>{back=true;post({type:"devEdit"})};
  window.addEventListener("focus",()=>{if(back&&panel.classList.contains("on"))ask();back=false});
  $('nav [data-page="dev"]').addEventListener("click",ask);
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type!=="dev"||m.tools&&!m.ready&&state?.ready)return; // the short answer is for the first look only
    if(m.report!=null)busy="";
    if(m.tools)state=m;
    if(m.ready||!m.tools)wait(reload,false);
    const text=m.report||m.error||"";
    if(m.tools&&!m.ready)status.replaceChildren(loading("Смотрю, какие версии есть в каталоге winget…"));else status.textContent=text;
    render();
  });
  // A plain browser: an example.
  if(!window.chrome?.webview){
    const lines=(...list)=>list.map(([line,version])=>({line,version}));
    state={ready:true,tools:[
      {id:"node",name:"Node.js",alone:true,other:null,versions:[{version:"24.18.0",home:"C:\\Program Files\\nodejs",on:true,line:"24"}],lines:lines(["26","26.12.1"],["24","24.22.3"],["22","22.24.0"],["20","20.20.2"]),updates:[{version:"24.18.0",available:"24.22.3"}]},
      {id:"python",name:"Python",other:null,versions:[{version:"3.13.17",home:"C:\\Program Files\\Python313",on:true,line:"3.13"},{version:"3.12.10",home:"C:\\Program Files\\Python312",on:false,line:"3.12"}],lines:lines(["3.15","3.15.3"],["3.14","3.14.11"],["3.13","3.13.17"],["3.12","3.12.10"]),updates:[]},
      {id:"java",name:"Java",other:null,versions:[],lines:lines(["27","27.0.1.104"],["25","25.0.5.102"],["21","21.0.13.102"],["17","17.0.21.102"]),updates:[]},
      {id:"dotnet",name:".NET SDK",other:null,versions:[{version:"10.0.301",home:"C:\\Program Files\\dotnet",on:true,line:"10"}],lines:lines(["11","11.0.101"],["10","10.0.405"]),updates:[]},
      {id:"go",name:"Go",other:null,versions:[],lines:lines(["","1.27.5"]),updates:[]},
      {id:"rust",name:"Rust",other:null,versions:[{version:"1.100.1",home:"C:\\Users\\me\\.cargo",on:true,line:""}],lines:[],updates:[]},
      {id:"git",name:"Git",other:null,versions:[{version:"2.55.0",home:"C:\\Program Files\\Git",on:true,line:""}],lines:lines(["","2.56.1.2"]),updates:[{version:"2.55.0",available:"2.56.1.2"}]}],
      variables:{mine:[{name:"JAVA_HOME",value:"C:\\Program Files\\Eclipse Adoptium\\jdk-21.0.13.102-hotspot"},{name:"Path",value:"C:\\Users\\me\\.cargo\\bin;C:\\old\\bin",folders:[{path:"C:\\Users\\me\\.cargo\\bin"},{path:"C:\\old\\bin",missing:true}]}],windows:[{name:"ComSpec",value:"%SystemRoot%\\system32\\cmd.exe"},{name:"NUMBER_OF_PROCESSORS",value:"24"}]}};
    render();
  }
})();
