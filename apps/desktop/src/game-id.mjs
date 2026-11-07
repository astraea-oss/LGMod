// Never infer a launcher from a display name or a bare numeric ID in the UI.
export function isGameId(value) {
  if(typeof value!=='string')return false;
  if(/^steam:[1-9][0-9]*$/.test(value))return value.length<=26&&BigInt(value.slice(6))<=18446744073709551615n;
  if(!value.startsWith('prism:'))return false;
  const local=value.slice(6);
  return local.length>0&&new TextEncoder().encode(local).length<=200&&!['.','..'].includes(local)&&!local.startsWith('-')&&!/[\p{Cc}/\\:]/u.test(local);
}
