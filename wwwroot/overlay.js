// «Мониторинг», «В играх»: the settings of the readings over a game. Every change is applied and saved at once.
(()=>{
  const corners=[...$("#overlayCorner").children],size=$("#overlaySize"),shade=$("#overlayShade"),every=$("#overlayEvery");
  const host=$("#overlayRows"),picture=$("#overlayPicture"),standardButton=$("#overlayStandard");
  const kinds={threads:"Загрузка потоков процессора",graph:"График времени кадров",gap:"Пустая строка"},MOST=30;
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  let own,sent=0,standard=[],hardware={},choice,before; // `before`: the rows to go back to, right after the standard ones were taken
  function show(){
    const on=$("#overlayOn");
    on.classList.toggle("on",own.on);on.setAttribute("aria-checked",String(own.on));
    picker.show();
    corners.forEach((b,i)=>{b.classList.toggle("on",i===own.corner);b.setAttribute("aria-pressed",String(i===own.corner))});
    for(const [range,value] of [[size,own.size],[shade,own.shade],[every,own.every]]){
      range.value=value;range.style.setProperty("--p",(value-range.min)/(range.max-range.min)*100+"%");
      range.nextElementSibling.textContent=range===every?(value/1000).toLocaleString("ru")+" сек":value+" %";
    }
  }
  // The answer to the second message brings the new picture.
  const change=part=>{Object.assign(own,part);show();sent=Date.now();post({type:"overlay",settings:own});post({type:"monitor",view:"В играх"})};
  // ---------- the constructor ----------
  const rowOf=(kind,name="",cells=["","",""])=>({cells,color:"#ffffff",kind,name,on:true}); // in the order Pulse sends them: the texts are compared
  // The lines on the page are the order of the rows.
  function save(undo){
    before=undo;
    standardButton.textContent=undo?"Отменить":"Вернуть исходный вид";
    change({rows:[...host.children].map(line=>line.row)});
  }
  // «{cpu}» and «{card}» are the names of the hardware: the page shows them as they are in the game.
  const spoken=name=>hardware[name]||name,written=text=>Object.keys(hardware).find(key=>hardware[key]===text)||text;
  function lineOf(row){
    const line=node("div","","overlayRow"),grip=node("button","⠿","grip"),eye=node("button","","switch"),drop=node("button","×","drop");
    const title=kinds[row.kind]?node("b",kinds[row.kind]):node("input","","inp");
    line.row=row;
    grip.title="Перетащите строку или нажмите стрелку вверх или вниз";grip.setAttribute("aria-label","Передвинуть строку");
    drop.title="Убрать строку";drop.setAttribute("aria-label","Убрать строку");
    const seen=()=>{line.classList.toggle("off",!row.on);eye.classList.toggle("on",row.on);eye.setAttribute("aria-checked",String(row.on))};
    eye.setAttribute("role","switch");eye.setAttribute("aria-label","Показывать строку");seen();
    eye.onclick=()=>{row.on=!row.on;seen();save()};
    drop.onclick=()=>{line.remove();save()};
    grip.onkeydown=e=>{
      const up=e.key==="ArrowUp",other=up?line.previousElementSibling:e.key==="ArrowDown"?line.nextElementSibling:null;
      if(!other)return;
      e.preventDefault();
      if(up)other.before(line);else other.after(line);
      grip.focus();save();
    };
    grip.onpointerdown=e=>{
      e.preventDefault();line.classList.add("moved");
      const move=e=>{
        const next=[...host.children].find(other=>{const box=other.getBoundingClientRect();return e.clientY<box.top+box.height/2})||null;
        if(next!==line&&next!==line.nextElementSibling)host.insertBefore(line,next);
      };
      const end=()=>{
        document.removeEventListener("pointermove",move);
        for(const type of ["pointerup","pointercancel"])document.removeEventListener(type,end);
        line.classList.remove("moved");save();
      };
      document.addEventListener("pointermove",move);
      for(const type of ["pointerup","pointercancel"])document.addEventListener(type,end);
    };
    line.append(grip,title);
    if(row.kind!=="gap"){
      const color=node("input");
      color.type="color";color.value=row.color;color.title="Цвет строки";color.setAttribute("aria-label","Цвет строки");
      color.onchange=()=>{row.color=color.value;save()};
      line.append(color);
    }
    line.append(eye,drop);
    if(title.tagName==="INPUT"){
      title.value=spoken(row.name);title.maxLength=24;title.placeholder="Без названия";title.setAttribute("aria-label","Название строки");
      title.onchange=()=>{row.name=written(title.value.trim());save()};
      const cells=node("div","","overlayCells");
      ["Слева","В центре","Справа"].forEach((place,i)=>{
        const select=choice.cloneNode(true);
        select.value=row.cells[i];select.title=place;select.setAttribute("aria-label",place);
        select.onchange=()=>{row.cells[i]=select.value;save()};
        cells.append(select);
      });
      line.append(cells);
    }
    return line;
  }
  const draw=rows=>host.replaceChildren(...rows.map(lineOf));
  standardButton.onclick=()=>{const now=own.rows,back=before;draw(back||structuredClone(standard));save(back?undefined:now)};
  $("#overlayAdd").onclick=e=>{
    const kind=e.target.dataset.kind;
    if(!kind)return;
    if(host.children.length>=MOST)return toast("Больше "+MOST+" строк добавить нельзя",true);
    const line=lineOf(rowOf(kind));
    host.append(line);save();
    (line.querySelector("input")||line.querySelector("button")).focus();
  };
  // ---------- the rest ----------
  $("#overlayOn").onclick=()=>change({on:!own.on});
  corners.forEach((b,i)=>b.onclick=()=>change({corner:i}));
  for(const [range,name] of [[size,"size"],[shade,"shade"],[every,"every"]]){
    range.oninput=()=>{own[name]=+range.value;sent=Date.now();show()};
    range.onchange=()=>change({[name]:+range.value});
  }
  const picker=keyPicker($("#overlayKey"),{key:()=>own.key,choose:key=>change({key}),alone:code=>!keyLetter(code)&&code!==192&&code!==32,why:"Добавьте Ctrl или Alt: одна буква нужна самой игре"});
  window.showOverlay=({settings,status,standard:usual,items,names:called,picture:image})=>{
    const known=JSON.stringify([own?.rows,hardware]);
    if(!choice){
      choice=node("select");choice.append(new Option("— пусто —",""));
      for(const [id,group,title] of items){
        let part=[...choice.children].find(g=>g.label===group&&g.tagName==="OPTGROUP");
        if(!part){part=node("optgroup");part.label=group;choice.append(part)}
        part.append(new Option(title,id));
      }
      standardButton.textContent="Вернуть исходный вид";
    }
    standard=usual;hardware=called||hardware;
    if(!own||Date.now()-sent>3000&&!picker.asking){own=settings;show()} // an answer on its way may still have the old values
    if(JSON.stringify([own.rows,hardware])!==known&&!host.contains(document.activeElement)||!host.children.length)draw(own.rows);
    if(image!=null){ // null: the sensors are being read, the last picture stays
      picture.hidden=!image;
      if(image)picture.src=image;
      picture.nextElementSibling.textContent=image?"":"Показывать нечего: все строки выключены";
    }
    const verdict=$("#overlayVerdict"),last=status.last,isGame=own.games?.[last]??status.isGame;
    $("#overlayStatus").textContent=!own.on?"":status.error?"Не получается: "+status.error:
      (status.hidden?"Сейчас спрятано, вернуть — "+keyName(own.key)+" в игре. ":"")+(last&&!isGame?"На весь экран была открыта программа "+last.split("\\").pop()+". Pulse не считает её игрой, поэтому показаний поверх неё нет.":
        status.game?"Последняя игра: "+status.game+".":"Запустите игру: показания появятся через две-три секунды.");
    verdict.hidden=!own.on||!last;
    verdict.textContent=isGame?"Это не игра":"Это игра";verdict.title=last||"";
    verdict.onclick=()=>change({games:{...own.games,[last]:!isGame}});
  };
  // A plain browser shows an example.
  const example=[rowOf("values","{cpu}",["cpuClock","","cpuHeat"]),rowOf("threads"),rowOf("values","AVG/1%",["fpsAverage","fpsLow1",""]),rowOf("graph")];
  if(!window.chrome?.webview)showOverlay({standard:example,items:[["fpsAverage","Кадры","FPS средний"],["fpsLow1","Кадры","FPS: худший 1 %"],["cpuClock","Процессор","Частота P- и E-ядер"],["cpuHeat","Процессор","Температура процессора"]],names:{"{cpu}":"13700KF"},picture:null,
    settings:{on:true,key:0x2005A,corner:0,size:100,shade:50,every:500,rows:structuredClone(example)},status:{game:"Game.exe · 131 FPS",last:"C:\\Apps\\Chat.exe",isGame:false,hidden:false,error:""}});
})();
