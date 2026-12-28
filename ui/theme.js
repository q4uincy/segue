// Look and feel, shared by both windows. name: background, text, muted, accent, text on accent.
const themes={Native:['#111113','#FAFAFA','#A1A1AA','#1DB954','#000'],Midnight:['#0a0e1f','#e6eaff','#8d96c2','#6c8cff','#050816'],Valorant:['#0f1923','#ece8e1','#97a0a8','#ff4655','#fff'],Spotify:['#121212','#fff','#b3b3b3','#1ed760','#000'],Dracula:['#282a36','#f8f8f2','#a7abc4','#bd93f9','#1e1f29'],Nord:['#2e3440','#eceff4','#a9b3c6','#88c0d0','#1d2129'],Sakura:['#fff1f5','#4a2533','#96687a','#e8578b','#fff'],Light:['#f7f8fa','#171a1f','#636b76','#2563eb','#fff'],Sunset:['#1d1020','#ffeee6','#c59aa5','#ff8a4c','#2a0f05'],Matrix:['#020703','#b8ffc4','#5fa86c','#00ff66','#001a08'],Mocha:['#1e1a17','#f1e6da','#ab9c8c','#d9a066','#241708'],OLED:['#000','#fff','#8a8a8a','#fff','#000']};
const fonts=['Segoe UI Variable','Segoe UI','Bahnschrift','Calibri','Georgia','Consolas','Comic Sans MS','Inter','Poppins','Space Grotesk','Orbitron','Press Start 2P'];
const web=fonts.slice(7);
const look=(k,d)=>{try{return localStorage.getItem(k)??d}catch{return d}};
function applyLook(){
  const root=document.documentElement,[bg,fg,mut,a,on]=themes[look('theme','Native')]||themes.Native,f=look('font',fonts[0]);
  for(const [k,v] of Object.entries({'--bg':bg,'--fg':fg,'--mut':mut,'--a':a,'--on':on,'--font':`"${f}"`}))v?root.style.setProperty(k,v):root.style.removeProperty(k);
  if(web.includes(f)&&!document.querySelector(`link[data-f="${f}"]`)){
    const l=document.createElement('link');l.rel='stylesheet';l.dataset.f=f;
    l.href='https://fonts.googleapis.com/css2?display=swap&family='+f.replaceAll(' ','+');document.head.append(l);
  }
  root.classList.toggle('still',look('motion','on')==='off');
}
document.head.insertAdjacentHTML('beforeend','<style>.still *,.still *::before,.still *::after{animation:none!important;transition:none!important}</style>');
addEventListener('storage',applyLook);applyLook();
