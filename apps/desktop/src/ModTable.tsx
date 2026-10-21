import {useEffect,useId,useRef,useState,type Dispatch,type SetStateAction,type ReactNode} from 'react';
import {columnWidth,normaliseModColumns,reorderModColumns,nextModSort,type ColumnId,type ColumnPreferences,type ModColumn} from './mod-columns.mjs';
import type {ModMenuTarget} from './ModActions';
function TableIcon({children,size=16}:{children:ReactNode;size?:number}) {return <svg className="icon" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;}
const SettingsIcon = () => <TableIcon size={19}><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" /></TableIcon>;
const MoreIcon = () => <TableIcon><circle className="filled" cx="5.5" cy="12" r="1.2" /><circle className="filled" cx="12" cy="12" r="1.2" /><circle className="filled" cx="18.5" cy="12" r="1.2" /></TableIcon>;
const CloseIcon = () => <TableIcon><path d="M6.5 6.5l11 11M17.5 6.5l-11 11" /></TableIcon>;
export function ModTable<T extends {id:string;name:string;enabled:boolean}>({rows,totalCount,enabledCount,locked,columns,defaultColumns,columnPrefs,setColumnPrefs,renderCell,onToggle,onToggleAll,onMenu,selectedId,menuId}:{
 rows:T[];totalCount:number;enabledCount:number;locked:boolean;columns:ModColumn[];defaultColumns:ColumnId[];
 columnPrefs:ColumnPreferences;setColumnPrefs:Dispatch<SetStateAction<ColumnPreferences>>;
 renderCell:(row:T,column:ColumnId)=>ReactNode;onToggle:(row:T)=>void;onToggleAll:()=>void;
 onMenu:(row:T,target:ModMenuTarget)=>void;selectedId?:string|null;menuId?:string|null;
}) {
 const helpId=useId();
 const [columnsOpen,setColumnsOpen]=useState(false);
 const columnResize=useRef<{id:ColumnId;x:number;width:number}|null>(null);
 const columnDrag=useRef<{id:ColumnId;x:number;y:number;active:boolean;target:ColumnId|null;after:boolean}|null>(null);
 const suppressColumnClick=useRef(false);
 const [draggedColumn,setDraggedColumn]=useState<{id:ColumnId;target:ColumnId|null;after:boolean}|null>(null);
 const [columnAnnouncement,setColumnAnnouncement]=useState('');
 useEffect(()=>{
  if(!columnsOpen)return;
  const close=(event:MouseEvent)=>{if(!(event.target as Element).closest('.column-options,.columns-button'))setColumnsOpen(false);};
  const escape=(event:KeyboardEvent)=>{if(event.key==='Escape')setColumnsOpen(false);};
  document.addEventListener('mousedown',close);document.addEventListener('keydown',escape);
  return()=>{document.removeEventListener('mousedown',close);document.removeEventListener('keydown',escape);};
 },[columnsOpen]);
 const shownColumns=columnPrefs.visible.map(id=>columns.find(column=>column.id===id)!).filter(Boolean);
 const moveColumn=(from:ColumnId,target:ColumnId,after:boolean)=>{
  setColumnPrefs(current=>reorderModColumns(current,from,target,after,columns,defaultColumns));
  setColumnAnnouncement(`${columns.find(column=>column.id===from)!.label} column moved ${after?'after':'before'} ${columns.find(column=>column.id===target)!.label}`);
 };
 const modGrid=`36px ${shownColumns.map(column=>column.id==='name'&&!columnPrefs.fixedName?`minmax(${columnPrefs.widths.name}px, 1fr)`:`${columnPrefs.widths[column.id]}px`).join(' ')} 32px`;
 const resizeModColumn=(id:ColumnId,width:number)=>setColumnPrefs(current=>({...current,fixedName:id==='name'||current.fixedName,widths:{...current.widths,[id]:columnWidth(id,width,columns)}}));
 const toggle=(item:T)=><button type="button" role="switch" aria-checked={item.enabled} aria-label={`${item.enabled?'Disable':'Enable'} ${item.name}`} className={item.enabled?'toggle on':'toggle'} disabled={locked} onClick={event=>{event.stopPropagation();onToggle(item);}}/>;
 return <>
      {columnsOpen && <section className="column-options" role="dialog" aria-label="Mod table columns" aria-modal="false">
        <div className="card-head"><strong>Columns</strong><span className="spacer" /><button className="button icon small ghost" aria-label="Close column settings" onClick={() => setColumnsOpen(false)}><CloseIcon /></button></div>
        {columns.map(column => <label key={column.id}><input type="checkbox" checked={columnPrefs.visible.includes(column.id)} disabled={column.id === "name"} onChange={event => setColumnPrefs(current => normaliseModColumns({...current, visible: event.target.checked ? [...current.visible, column.id] : current.visible.filter(id => id !== column.id)}, columns, defaultColumns))} />{column.label}</label>)}
        <small className="muted">Drag column titles to reorder; click to sort. Alt + Left/Right moves a focused title. Drag dividers to resize, or focus a divider and use the arrow keys. Extra columns can be scrolled horizontally.</small>
        <button className="button small" onClick={() => setColumnPrefs(normaliseModColumns(undefined, columns, defaultColumns))}>Reset columns</button>
      </section>}
      <div className="mod-table-scroll" tabIndex={0} aria-label="Installed mod table; scroll horizontally for additional columns" onKeyDown={event => { if (event.target !== event.currentTarget || !["ArrowLeft","ArrowRight"].includes(event.key)) return; event.preventDefault(); event.currentTarget.scrollBy({left: event.key === "ArrowLeft" ? -80 : 80}); }}>
      <div role="table" aria-label="Installed mods" style={{minWidth: 108 + shownColumns.reduce((total, column) => total + columnPrefs.widths[column.id], 0)}}>
        <div className="mod-head" role="row" style={{gridTemplateColumns: modGrid}}><span role="columnheader" aria-label="Enable or disable all installed mods"><button type="button" role="checkbox" aria-checked={enabledCount === totalCount ? true : enabledCount === 0 ? false : "mixed"} aria-label={enabledCount === totalCount ? "Disable all installed mods" : "Enable all installed mods"} data-tooltip={`${enabledCount === totalCount ? "Disable" : "Enable"} all installed mods, including those hidden by the filter. Save a configuration first to restore this selection later.`} className={`toggle${enabledCount === totalCount ? " on" : enabledCount > 0 ? " mixed" : ""}`} disabled={locked} onClick={() => onToggleAll()} /></span>
          {shownColumns.map(column => <div className={`mod-column-head${draggedColumn?.id === column.id ? " column-dragging" : ""}${draggedColumn?.target === column.id && draggedColumn.id !== column.id ? draggedColumn.after ? " column-drop-after" : " column-drop-before" : ""}`} data-mod-column={column.id} role="columnheader" key={column.id} aria-sort={columnPrefs.sort?.column === column.id ? columnPrefs.sort.direction === "asc" ? "ascending" : "descending" : "none"}><button className="column-sort" aria-describedby={helpId} data-tooltip={`Sort by ${column.label}${column.id === "installed" && columnPrefs.sort?.column !== column.id ? ": newest first" : ""}. Drag to reorder; Alt + Left/Right also moves this column.`}
            onClick={event => { if (event.detail > 0 && suppressColumnClick.current) { suppressColumnClick.current = false; return; } setColumnPrefs(current => ({...current, sort: nextModSort(current.sort, column.id)})); }}
            onPointerDown={event => { if (event.button !== 0 || columnResize.current) return; suppressColumnClick.current = false; columnDrag.current = {id: column.id, x: event.clientX, y: event.clientY, active: false, target: null, after: false}; event.currentTarget.setPointerCapture(event.pointerId); }}
            onPointerMove={event => {
              const drag = columnDrag.current; if (!drag || drag.id !== column.id) return;
              if (!drag.active && Math.hypot(event.clientX - drag.x, event.clientY - drag.y) < 8) return;
              drag.active = true; event.preventDefault();
              const target = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>("[data-mod-column]");
              drag.target = target?.dataset.modColumn as ColumnId ?? null;
              drag.after = Boolean(target && event.clientX > target.getBoundingClientRect().left + target.getBoundingClientRect().width / 2);
              const scroller = event.currentTarget.closest<HTMLElement>(".mod-table-scroll");
              if (scroller) { const rect = scroller.getBoundingClientRect(); if (event.clientX < rect.left + 36) scroller.scrollBy({left: -20}); else if (event.clientX > rect.right - 36) scroller.scrollBy({left: 20}); }
              setDraggedColumn({id: drag.id, target: drag.target, after: drag.after});
            }}
            onPointerUp={event => { const drag = columnDrag.current; columnDrag.current = null; setDraggedColumn(null); if (drag?.active) { suppressColumnClick.current = true; if (drag.target && drag.target !== drag.id) moveColumn(drag.id, drag.target, drag.after); } if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId); }}
            onPointerCancel={() => { if (columnDrag.current?.active) suppressColumnClick.current = true; columnDrag.current = null; setDraggedColumn(null); }}
            onLostPointerCapture={() => { if (columnDrag.current?.active) suppressColumnClick.current = true; columnDrag.current = null; setDraggedColumn(null); }}
            onKeyDown={event => {
              if (event.key === "Escape" && columnDrag.current) { event.preventDefault(); suppressColumnClick.current = true; columnDrag.current = null; setDraggedColumn(null); return; }
              if (!event.altKey || !["ArrowLeft", "ArrowRight"].includes(event.key)) return;
              event.preventDefault(); const index = columnPrefs.visible.indexOf(column.id); const target = columnPrefs.visible[index + (event.key === "ArrowLeft" ? -1 : 1)]; if (target) moveColumn(column.id, target, event.key === "ArrowRight");
            }}>{column.label}{columnPrefs.sort?.column === column.id && <span aria-hidden="true">{columnPrefs.sort.direction === "asc" ? "↑" : "↓"}</span>}</button><span className="column-resize" role="separator" aria-label={`Resize ${column.label} column`} aria-orientation="vertical" aria-valuemin={column.min} aria-valuemax={column.max} aria-valuenow={columnPrefs.widths[column.id]} tabIndex={0}
            onPointerDown={event => { if (event.button !== 0) return; event.preventDefault(); columnResize.current = {id: column.id, x: event.clientX, width: event.currentTarget.parentElement!.getBoundingClientRect().width}; event.currentTarget.setPointerCapture(event.pointerId); }}
            onPointerMove={event => { const resizing = columnResize.current; if (resizing?.id === column.id) resizeModColumn(column.id, resizing.width + event.clientX - resizing.x); }}
            onPointerUp={event => { columnResize.current = null; if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId); }}
            onPointerCancel={() => { columnResize.current = null; }} onLostPointerCapture={() => { columnResize.current = null; }}
            onDoubleClick={() => resizeModColumn(column.id, column.width)}
            onKeyDown={event => { if (!["ArrowLeft","ArrowRight","Home","End"].includes(event.key)) return; event.preventDefault(); const width = event.currentTarget.parentElement!.getBoundingClientRect().width; resizeModColumn(column.id, event.key === "Home" ? column.min : event.key === "End" ? column.max : width + (event.key === "ArrowLeft" ? -1 : 1) * (event.shiftKey ? 50 : 10)); }} /></div>)}
          <span role="columnheader"><button className="button icon small ghost columns-button" aria-label="Choose mod columns" aria-expanded={columnsOpen} onClick={() => setColumnsOpen(value => !value)}><SettingsIcon /></button></span>
        </div>
        {rows.map((item) => <div role="row" className={`mod-row ${item.enabled ? "" : "off"} ${selectedId === item.id ? "selected" : ""}`} key={item.id} style={{gridTemplateColumns: modGrid}}
          onContextMenu={event => { event.preventDefault(); onMenu(item, {modId: item.id, x: event.clientX, y: event.clientY, opener: event.currentTarget.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]')!}); }}
          onKeyDown={event => { if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) { event.preventDefault(); const opener = event.target as HTMLElement; const rect = opener.getBoundingClientRect(); onMenu(item, {modId: item.id, x: rect.left, y: rect.bottom, opener}); } }}>
          <span role="cell">{toggle(item)}</span>
          {shownColumns.map(column => <div role="cell" className={`mod-cell mod-cell-${column.id}`} key={column.id}>{renderCell(item, column.id)}</div>)}
          <span role="cell"><button className="button icon small ghost" aria-label={`Actions for ${item.name}`} aria-haspopup="menu" aria-expanded={menuId === item.id} data-tooltip="Mod actions" onClick={event => { const rect = event.currentTarget.getBoundingClientRect(); onMenu(item, {modId: item.id, x: rect.right, y: rect.bottom, opener: event.currentTarget}); }}><MoreIcon /></button></span>
        </div>)}
      </div></div>
      {rows.length === 0 && <div className="empty" role="status"><strong>No matching mods</strong><span>Try another search or change the mod filter.</span></div>}
      <span className="column-help" id={helpId}>Click a column title to sort, drag it to reorder, or use Alt + Left or Right while focused. Escape cancels a drag.</span>
      <span className="column-help" role="status" aria-live="polite">{columnAnnouncement}</span>
 </>;
}
