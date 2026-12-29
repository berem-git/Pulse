// «Память»: the voltages of the modules and of the memory controller under the names an MSI BIOS gives them. Written only with «Применить»,
// around the BIOS, how far says the app. CPU VDDQ and CPU VDD2 can only be read: from Windows nothing is known to set them.
(()=>{
  const panel=$("#ram"),node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  // Steps away from the BIOS, the same for every module.
  let rails=[],draft=[],bars=[];
  const moved=()=>rails.some((rail,i)=>draft[i]!==rail.steps),volt=mv=>(mv/1000).toFixed(mv%10?3:2).replace(".",",")+" В";
  function bar({title,step,least,most,bios},i){
    const label=node("label",title,"gpuLine railLine"),range=node("input"),value=node("b"),out=node("output"),same=[...new Set(bios)];
    Object.assign(range,{type:"range",min:least,max:most,step:1});range.setAttribute("aria-label",title);
    range.oninput=()=>{draft[i]=+range.value;show()};
    label.show=()=>{
      const away=draft[i]*step,text=same.map(mv=>volt(mv+away)).join(" / ");
      range.value=draft[i];range.style.setProperty("--p",(draft[i]-least)/(most-least||1)*100+"%");range.setAttribute("aria-valuetext",text);
      value.textContent=text;out.textContent=away?(away>0?"+":"−")+Math.abs(away)+" мВ, в BIOS "+same.map(volt).join(" / "):"как в BIOS";
    };
    label.append(range,value,out);return label;
  }
  function show(){
    bars.forEach(b=>b.show());
    $("#ramChanged").hidden=!moved();$("#ramBack").hidden=!draft.some(Boolean);
  }
  function receive(m){
    rails=m.rails;draft=rails.map(rail=>rail.steps);bars=rails.map(bar);
    $("#ramRails").replaceChildren(...bars,...m.notes.map(text=>node("p",text,"diskNote")));show();
  }
  function live(groups){
    const d=window.mainTiles(groups,"Память");if(!d)return;
    $("#ramName").textContent=d.name?"Память · "+d.name:"Память";$("#ramLive").replaceChildren(d.tiles);
    const read=(group,title)=>groups.filter(g=>g.title.startsWith(group)).flatMap(g=>g.rows).find(r=>r.title===title)?.value;
    $("#ramFixed").replaceChildren(...[["CPU VDDQ Voltage",read("Оперативная память · тайминги","VDDQ TX")],["CPU VDD2 Voltage",read("Материнская плата","Контроллер памяти (VDD2)")]].filter(([,value])=>value)
      .map(([title,value])=>{const line=node("div",title,"gpuLine railLine");line.append(node("span"),node("b",value),node("output","меняется только в BIOS"));return line}));
  }
  $("#ramReset").onclick=()=>{draft=rails.map(rail=>rail.steps);show()};
  $("#ramBack").onclick=()=>{draft=draft.map(()=>0);show()};
  $("#ramApply").onclick=()=>{rails.forEach((rail,i)=>rail.steps=draft[i]);show();post({type:"ramApply",steps:Object.fromEntries(rails.map(rail=>[rail.title,rail.steps]))})};

  let timer;
  const ask=()=>{clearTimeout(timer);if(!panel.classList.contains("on")||document.hidden)return;post({type:"monitor",view:"Память"});timer=setTimeout(ask,2000)};
  $('nav [data-page="ram"]').addEventListener("click",()=>{if(!moved())post({type:"ramVolts"});setTimeout(ask)});
  document.addEventListener("visibilitychange",ask);
  if(window.chrome?.webview)window.chrome.webview.addEventListener("message",({data:m})=>{
    if(m.type==="ramVolts")receive(m);
    if(m.type==="monitor"&&m.data&&panel.classList.contains("on"))live(m.data.groups);
  });
  // A plain browser shows an example.
  else{
    const group=(title,rows)=>({title,folds:[],rows:Object.entries(rows).map(([title,value])=>({title,value,min:value,max:value}))}),rail=(title,least,most,steps,...bios)=>({title,step:10,least,most,steps,bios});
    receive({rails:[rail("DRAM Voltage",-5,5,0,1470,1470),rail("DRAM VDDQ Voltage",-5,5,-1,1440,1440),rail("CPU SA Voltage",-18,17,0,1180)],notes:[]});
    live([group("Оперативная память · загрузка",{"Загрузка":"41 %"}),group("Планка · DIMMA2",{"Температура":"42 °C"}),group("Планка · DIMMB2",{"Температура":"43 °C"}),
      group("Оперативная память · тайминги",{"Частота":"3600 МГц","VDDQ TX":"1,350 В"}),group("Материнская плата · Пример",{"Контроллер памяти (VDD2)":"1,408 В"})]);
  }
})();
