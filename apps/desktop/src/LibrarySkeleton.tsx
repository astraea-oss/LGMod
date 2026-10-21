import type {CSSProperties} from 'react';

type BlockProps={width:string|number;height?:number;className?:string};
export function SkeletonBlock({width,height=10,className=''}:BlockProps) {
  return <span className={`skeleton-block ${className}`} style={{width,height} as CSSProperties}/>;
}

/** Real game-item geometry, with no assumed game names or installation IDs. */
export function GameListSkeleton() {
  return <div aria-hidden="true" data-testid="game-list-skeleton">
    {[0,1,2].map(index=><div className="game-item skeleton-game-card" key={index}>
      <span className="game-thumb skeleton-block"/>
      <span className="game-item-text skeleton-game-copy"><SkeletonBlock width={91} height={11}/><SkeletonBlock width={62} height={8}/></span>
    </div>)}
  </div>;
}

export function LibraryPageSkeleton({compact=false}:{compact?:boolean}) {
  return <div className="library-page-skeleton" data-testid="library-page-skeleton">
    <span className="column-help" role="status">Loading game library…</span>
    <div aria-hidden="true">
      <header className={`hero skeleton-hero${compact?' compact':''}`}>
        <div className="hero-title"><SkeletonBlock width={255} height={compact?25:34}/></div>
      </header>
      <div className="action-bar"><SkeletonBlock width={151} height={40} className="skeleton-button"/><SkeletonBlock width={40} height={40} className="skeleton-button"/></div>
      <div className="tab-row skeleton-tab-row"><SkeletonBlock width={57}/><SkeletonBlock width={32}/><SkeletonBlock width={88}/><SkeletonBlock width={39}/></div>
      {compact?<div className="mod-table">
        <div className="configuration-toolbar"><SkeletonBlock width={91}/><SkeletonBlock width={83} height={8}/><span className="spacer"/><SkeletonBlock width={150} height={27} className="skeleton-button"/></div>
        <div className="mod-head skeleton-mod-grid"><SkeletonBlock width={29} height={14} className="skeleton-toggle"/><SkeletonBlock width={38} height={8}/><SkeletonBlock width={44} height={8}/><SkeletonBlock width={28} height={8}/><SkeletonBlock width={38} height={8}/></div>
        {[76,66,52,84,72,42,63].map((width,index)=><div className="mod-row skeleton-mod-grid" key={index}><SkeletonBlock width={29} height={14} className="skeleton-toggle"/><SkeletonBlock width={`${width}%`}/><SkeletonBlock width={35} height={8}/><SkeletonBlock width={57} height={8}/><SkeletonBlock width={34} height={8}/></div>)}
      </div>:<div className="overview">
        {[0,1,2].map(index=><div className="card skeleton-card" key={index}><SkeletonBlock width={index===1?96:112}/><SkeletonBlock width={index===1?'62%':'76%'} height={9}/></div>)}
      </div>}
    </div>
  </div>;
}
