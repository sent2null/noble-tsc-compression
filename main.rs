use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const MAGIC_HEADER: &[u8; 4] = b"CTSC";
const MAGIC_TRAILER: &[u8; 4] = b"STDC";
const VERSION_V2: u16 = 0x0200;
const J_SELF_DIM: u16 = 64;
const TOPOLOGY_RAW_AGNOSTIC: u8 = 4;
const FLAG_STORE: u8 = 0x00;
const FLAG_PAQ_V23: u8 = 0x17;

const NUM_Q_MODES: usize = 5;
const NUM_HASH_MODELS: usize = 20; // Q1: Clean v12 20-model 1-Slot-Per-Byte ContextPool
const NUM_MIXER_CONTEXTS: usize = NUM_Q_MODES * 256;

// Layer 1 Worker input counts (Pure-DCC Fractal Cascade v18)
const W1A_INPUTS: usize = 26; // Order0, Order1 + 9 somatic/harmonic models (18) + byte-gap (2) + h8/h12 (2) + O8-PPM-D (2)
const W1B_INPUTS: usize = 22; // 7 lexical/case/sparse-cap/sent/J_base models (14) + STMP (2) + Trie (2) + SAC/dipole (2) + sent_start/cap (2)
const W1C_INPUTS: usize = 18; // 2 structural Q[x] models (4) + 5 ICMs (5) + 16M-DMC (1) + Trie Struct/Meta (2) + q_mode (1) + hw0/hjbase (2) + interwiki (1) + H_para (2)
const W1D_INPUTS: usize = 14; // Q2: 4-Cursor MatchModel w/ O16/O24 (8) + h8/h12 (4) + h10_sparse (2)
const L2_INPUTS: usize = 14;  // [L1A, L1B, L1C, L1D, L_stmp, L_trie, L_match0, L_match_cf, L_match_w, L_dmc, L_icm_o6, L_ppm, L_hpara, L0]

// Q3: 1 GiB Prose Pool + Isolated 256 MiB Structural Pool (32B Atomic Byte-Tree Slots, 1-hit alloc)
const PROSE_BUCKETS: usize = 1 << 23;  // 1 GiB (8,388,608 buckets * 4 * 32B)
const STRUCT_BUCKETS: usize = 1 << 21; // 256 MiB (2,097,152 buckets * 4 * 32B)

#[inline(always)]
fn prefetch_read<T>(ptr: *const T) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T0 }>(ptr as *const i8);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = ptr;
}

const MODE_SALTS: [u32; NUM_Q_MODES] = [
    0x1357_9BDF,
    0x2468_ACE0,
    0x9E37_79B9,
    0x85EB_CA6B,
    0xC2B2_AE35,
];

// Per-mode APM2 learning rate shifts
const MODE_APM_RATES: [i32; NUM_Q_MODES] = [3, 1, 2, 2, 1];

const GIST_64: [&[u8]; 64] = [
    b"the", b"of", b"and", b"in", b"to", b"a", b"is", b"was", b"for", b"that", b"as", b"on",
    b"with", b"by", b"it", b"from", b"at", b"or", b"are", b"be", b"this", b"which", b"an", b"were",
    b"not", b"but", b"have", b"had", b"has", b"his", b"he", b"they", b"one", b"all", b"their", b"also",
    b"its", b"who", b"been", b"more", b"can", b"other", b"into", b"two", b"first", b"she", b"her", b"new",
    b"there", b"than", b"may", b"time", b"no", b"only", b"some", b"such", b"when", b"up", b"out", b"about",
    b"over", b"after", b"most", b"many",
];

const J_BASE_1200: [&[u8]; 1200] = [
    b"able", b"above", b"accept", b"access", b"accord", b"account", b"across", b"act", b"action", b"active", b"actual", b"add",
    b"address", b"admin", b"adopt", b"advance", b"affect", b"afford", b"afraid", b"africa", b"again", b"against", b"age", b"agency",
    b"agent", b"agree", b"ahead", b"aid", b"aim", b"air", b"album", b"align", b"allow", b"almost", b"alone", b"along",
    b"already", b"alter", b"although", b"always", b"among", b"amount", b"ancient", b"andrew", b"angle", b"animal", b"announce", b"annual",
    b"another", b"answer", b"any", b"anyone", b"anything", b"apart", b"appeal", b"appear", b"apply", b"approach", b"april", b"arch",
    b"area", b"argue", b"arise", b"arm", b"army", b"around", b"arrange", b"arrest", b"arrive", b"art", b"article", b"artist",
    b"asia", b"aside", b"ask", b"aspect", b"assert", b"assess", b"asset", b"assign", b"assist", b"assume", b"assure", b"attach",
    b"attack", b"attempt", b"attend", b"attract", b"august", b"author", b"auto", b"avail", b"average", b"avoid", b"award", b"aware",
    b"away", b"baby", b"back", b"background", b"bad", b"bag", b"balance", b"ball", b"ban", b"band", b"bank", b"bar",
    b"base", b"basic", b"basis", b"battle", b"bay", b"bear", b"beat", b"beauty", b"became", b"because", b"become", b"bed",
    b"before", b"began", b"begin", b"behind", b"being", b"belief", b"believe", b"belong", b"below", b"belt", b"bench", b"bend",
    b"beneath", b"benefit", b"beside", b"best", b"better", b"between", b"beyond", b"big", b"bill", b"billion", b"bind", b"bio",
    b"bird", b"birth", b"bit", b"black", b"blade", b"blame", b"blank", b"blast", b"blend", b"bless", b"blind", b"block",
    b"blood", b"blow", b"blue", b"board", b"boat", b"body", b"boil", b"bold", b"bomb", b"bond", b"bone", b"book",
    b"boom", b"boost", b"boot", b"border", b"bore", b"born", b"borrow", b"boss", b"both", b"bother", b"bottom", b"bound",
    b"bow", b"box", b"boy", b"brain", b"branch", b"brand", b"brave", b"bread", b"break", b"breath", b"breed", b"brick",
    b"bridge", b"brief", b"bright", b"bring", b"broad", b"broke", b"broken", b"brother", b"brought", b"brown", b"brush", b"bubble",
    b"bucket", b"budget", b"build", b"built", b"bulk", b"bullet", b"bunch", b"burden", b"burn", b"burst", b"bury", b"bus",
    b"bush", b"business", b"busy", b"butter", b"button", b"buy", b"buyer", b"cable", b"cage", b"cake", b"calculate", b"call",
    b"calm", b"came", b"camera", b"camp", b"campaign", b"cancel", b"cancer", b"candidate", b"candle", b"candy", b"cap", b"capable",
    b"capital", b"captain", b"capture", b"car", b"carbon", b"card", b"care", b"career", b"careful", b"carry", b"case", b"cash",
    b"cast", b"castle", b"cat", b"catch", b"category", b"cattle", b"cause", b"cease", b"ceiling", b"celebrate", b"cell", b"center",
    b"central", b"century", b"ceremony", b"certain", b"chain", b"chair", b"challenge", b"chamber", b"champion", b"chance", b"change", b"channel",
    b"chaos", b"chapter", b"character", b"charge", b"charity", b"chart", b"chase", b"cheap", b"check", b"cheek", b"cheer", b"cheese",
    b"chemical", b"chest", b"chicken", b"chief", b"child", b"children", b"china", b"choice", b"choose", b"chose", b"chosen", b"church",
    b"circle", b"citizen", b"city", b"civil", b"claim", b"class", b"classic", b"clean", b"clear", b"clerk", b"click", b"client",
    b"cliff", b"climate", b"climb", b"cling", b"clinic", b"clip", b"clock", b"clone", b"close", b"cloth", b"cloud", b"club",
    b"clue", b"cluster", b"coach", b"coal", b"coast", b"coat", b"code", b"coffee", b"coin", b"cold", b"collapse", b"collar",
    b"collect", b"college", b"colony", b"color", b"column", b"combine", b"come", b"comfort", b"command", b"comment", b"commerce", b"commission",
    b"commit", b"committee", b"common", b"communicate", b"community", b"company", b"compare", b"compete", b"compile", b"complain", b"complete", b"complex",
    b"compose", b"compound", b"compute", b"conceal", b"concentrate", b"concept", b"concern", b"concert", b"conclude", b"concrete", b"condition", b"conduct",
    b"confer", b"confess", b"confidence", b"confirm", b"conflict", b"conform", b"confuse", b"connect", b"conscious", b"consensus", b"consequence", b"consider",
    b"consist", b"console", b"constant", b"construct", b"consult", b"consume", b"contact", b"contain", b"content", b"contest", b"context", b"continue",
    b"contract", b"contrast", b"contribute", b"control", b"convert", b"convey", b"convince", b"cook", b"cool", b"cooperate", b"coordinate", b"cope",
    b"copy", b"core", b"corn", b"corner", b"corporate", b"correct", b"cost", b"cotton", b"couch", b"could", b"council", b"count",
    b"counter", b"country", b"county", b"couple", b"courage", b"course", b"court", b"cousin", b"cover", b"cow", b"crack", b"craft",
    b"crash", b"crazy", b"cream", b"create", b"creature", b"credit", b"creek", b"crew", b"cricket", b"crime", b"crisis", b"crisp",
    b"critic", b"crop", b"cross", b"crowd", b"crown", b"crucial", b"crude", b"cruel", b"cruise", b"crush", b"cry", b"crystal",
    b"cube", b"culture", b"cup", b"cure", b"curious", b"current", b"curriculum", b"curtain", b"curve", b"custom", b"customer", b"cut",
    b"cycle", b"dad", b"daily", b"damage", b"damp", b"dance", b"danger", b"dare", b"dark", b"data", b"database", b"date",
    b"daughter", b"dawn", b"day", b"dead", b"deal", b"dealer", b"dear", b"death", b"debate", b"debt", b"decade", b"decay",
    b"decide", b"decision", b"deck", b"declare", b"decline", b"decorate", b"decrease", b"dedicate", b"deep", b"defeat", b"defend", b"define",
    b"definite", b"degree", b"delay", b"delete", b"deliberate", b"delicate", b"delight", b"deliver", b"demand", b"democracy", b"demon", b"demonstrate",
    b"denial", b"dense", b"deny", b"depart", b"depend", b"deposit", b"depress", b"depth", b"derive", b"describe", b"desert", b"deserve",
    b"design", b"desire", b"desk", b"desperate", b"despite", b"destroy", b"detail", b"detect", b"determine", b"develop", b"device", b"devil",
    b"devote", b"diagram", b"dial", b"dialogue", b"diamond", b"diary", b"dice", b"dictate", b"die", b"differ", b"different", b"difficult",
    b"dig", b"digital", b"dignity", b"dimension", b"diminish", b"dinner", b"dip", b"direct", b"direction", b"director", b"dirt", b"disable",
    b"disagree", b"disappear", b"disappoint", b"disaster", b"disc", b"discipline", b"disclose", b"discount", b"discourse", b"discover", b"discuss", b"disease",
    b"dish", b"disk", b"dismiss", b"display", b"dispute", b"dissolve", b"distance", b"distant", b"distinct", b"distinguish", b"distribute", b"district",
    b"disturb", b"dive", b"diverse", b"divide", b"divine", b"division", b"divorce", b"doctor", b"document", b"dog", b"dollar", b"domain",
    b"domestic", b"dominant", b"dominate", b"donate", b"done", b"donor", b"door", b"dose", b"dot", b"double", b"doubt", b"down",
    b"dozen", b"draft", b"drag", b"dragon", b"drama", b"dramatic", b"draw", b"drawer", b"dream", b"dress", b"drift", b"drill",
    b"drink", b"drive", b"driver", b"drop", b"drove", b"drown", b"drug", b"drum", b"dry", b"duck", b"due", b"duke",
    b"dull", b"dumb", b"dump", b"duration", b"during", b"dust", b"duty", b"dynamic", b"each", b"eager", b"eagle", b"ear",
    b"early", b"earn", b"earth", b"ease", b"east", b"eastern", b"easy", b"eat", b"echo", b"economic", b"economy", b"edge",
    b"edit", b"edition", b"editor", b"educate", b"effect", b"effective", b"efficient", b"effort", b"egg", b"eight", b"either", b"elaborate",
    b"elbow", b"elder", b"elect", b"electric", b"electron", b"element", b"elephant", b"elevate", b"eleven", b"eliminate", b"elite", b"else",
    b"email", b"embarrass", b"embassy", b"embed", b"embrace", b"emerge", b"emotion", b"emphasis", b"empire", b"employ", b"empty", b"enable",
    b"enclose", b"encounter", b"encourage", b"end", b"endless", b"endorse", b"endure", b"enemy", b"energy", b"enforce", b"engage", b"engine",
    b"engineer", b"english", b"enhance", b"enjoy", b"enormous", b"enough", b"ensure", b"enter", b"enterprise", b"entertain", b"entire", b"entity",
    b"entrance", b"entry", b"envelope", b"environment", b"episode", b"equal", b"equip", b"era", b"erase", b"erect", b"error", b"escape",
    b"especially", b"essay", b"essence", b"establish", b"estate", b"estimate", b"eternal", b"ethic", b"ethnic", b"europe", b"evaluate", b"even",
    b"evening", b"event", b"eventually", b"ever", b"every", b"everyone", b"everything", b"evidence", b"evil", b"evolve", b"exact", b"exam",
    b"example", b"exceed", b"excellent", b"except", b"excess", b"exchange", b"excite", b"exclude", b"excuse", b"execute", b"executive", b"exercise",
    b"exhaust", b"exhibit", b"exist", b"exit", b"expand", b"expect", b"expense", b"experience", b"experiment", b"expert", b"explain", b"explode",
    b"exploit", b"explore", b"export", b"expose", b"express", b"extend", b"extent", b"external", b"extra", b"extract", b"extreme", b"eye",
    b"fabric", b"face", b"facility", b"fact", b"factor", b"factory", b"fade", b"fail", b"failure", b"faint", b"fair", b"faith",
    b"fall", b"false", b"fame", b"familiar", b"family", b"famous", b"fan", b"fancy", b"fantastic", b"far", b"fare", b"farm",
    b"farmer", b"fashion", b"fast", b"fat", b"fatal", b"fate", b"father", b"fault", b"favor", b"favorite", b"fear", b"feast",
    b"feather", b"feature", b"february", b"federal", b"fee", b"feed", b"feel", b"fellow", b"female", b"fence", b"festival", b"fetch",
    b"fever", b"few", b"fiber", b"fiction", b"field", b"fierce", b"fifteen", b"fifth", b"fifty", b"fight", b"figure", b"file",
    b"fill", b"film", b"filter", b"final", b"finance", b"find", b"fine", b"finger", b"finish", b"fire", b"firm", b"fish",
    b"fist", b"fit", b"five", b"fix", b"flag", b"flame", b"flash", b"flat", b"flavor", b"flaw", b"flee", b"flesh",
    b"flew", b"flex", b"flight", b"flip", b"float", b"flock", b"flood", b"floor", b"flour", b"flow", b"flower", b"fluid",
    b"flush", b"fly", b"foam", b"focus", b"fog", b"fold", b"folk", b"follow", b"fond", b"food", b"fool", b"foot",
    b"football", b"force", b"forecast", b"foreign", b"forest", b"forever", b"forget", b"forgive", b"fork", b"form", b"formal", b"format",
    b"former", b"formula", b"fort", b"forth", b"fortune", b"forty", b"forward", b"fossil", b"foster", b"fought", b"found", b"foundation",
    b"founder", b"four", b"fourth", b"fraction", b"fragile", b"frame", b"frank", b"fraud", b"free", b"freedom", b"freeze", b"french",
    b"frequent", b"fresh", b"friend", b"fright", b"frog", b"front", b"frost", b"frown", b"froze", b"fruit", b"frustrate", b"fry",
    b"fuel", b"full", b"fun", b"function", b"fund", b"fundamental", b"funeral", b"funny", b"fur", b"furnace", b"furnish", b"further",
    b"fury", b"fuse", b"future", b"gain", b"galaxy", b"gallery", b"game", b"gang", b"gap", b"garage", b"garbage", b"garden",
    b"garlic", b"gas", b"gate", b"gather", b"gauge", b"gave", b"gaze", b"gear", b"gender", b"general", b"generate", b"generous",
    b"genetic", b"genius", b"genre", b"gentle", b"genuine", b"geography", b"geometry", b"german", b"gesture", b"get", b"ghost", b"giant",
    b"gift", b"giggle", b"ginger", b"girl", b"give", b"given", b"glad", b"glance", b"glare", b"glass", b"gleam", b"glide",
    b"glimpse", b"glitter", b"global", b"globe", b"gloom", b"glory", b"gloss", b"glove", b"glow", b"glue", b"go", b"goal",
    b"goat", b"god", b"gold", b"golden", b"golf", b"gone", b"good", b"goose", b"gore", b"gorgeous", b"gospel", b"got",
    b"govern", b"government", b"governor", b"grab", b"grace", b"grade", b"gradual", b"graduate", b"grain", b"grand", b"grant", b"grape",
    b"graph", b"grasp", b"grass", b"grateful", b"grave", b"gravel", b"gravity", b"gray", b"great", b"greed", b"greek", b"green",
    b"greet", b"grew", b"grey", b"grid", b"grief", b"grill", b"grim", b"grin", b"grind", b"grip", b"groan", b"grocery",
    b"groom", b"groove", b"gross", b"ground", b"group", b"grow", b"growth", b"guarantee", b"guard", b"guess", b"guest", b"guide",
    b"guilt", b"guitar", b"gulf", b"gun", b"guy", b"gym", b"habit", b"habitat", b"hair", b"half", b"hall", b"halt",
    b"hammer", b"hand", b"handle", b"hang", b"happen", b"happy", b"harbor", b"hard", b"hardly", b"hardware", b"harm", b"harmony",
    b"harness", b"harsh", b"harvest", b"haste", b"hat", b"hatch", b"hate", b"haul", b"haunt", b"haven", b"hawk", b"hay",
    b"hazard", b"head", b"heal", b"health", b"heap", b"hear", b"heard", b"heart", b"heat", b"heaven", b"heavy", b"hedge",
    b"heel", b"height", b"heir", b"held", b"helicopter", b"hell", b"hello", b"helmet", b"help", b"hence", b"herb", b"herd",
    b"here", b"heritage", b"hero", b"hesitate", b"hey", b"hidden", b"hide", b"high", b"highway", b"hike", b"hill", b"him",
    b"himself", b"hint", b"hip", b"hire", b"history", b"hit", b"hobby", b"hockey", b"hold", b"hole", b"holiday", b"hollow",
    b"holy", b"home", b"honest", b"honey", b"honor", b"hood", b"hook", b"hope", b"horizon", b"horn", b"horror", b"horse",
    b"hospital", b"host", b"hot", b"hotel", b"hour", b"house", b"hover", b"how", b"however", b"huge", b"human", b"humble",
    b"humor", b"hundred", b"hung", b"hunger", b"hunt", b"hurdle", b"hurl", b"hurry", b"hurt", b"husband", b"hut", b"hybrid",
];

const PREFIXES: [&[u8]; 8] = [b"un", b"re", b"in", b"dis", b"non", b"pre", b"sub", b"over"];
const SUFFIXES: [&[u8]; 12] = [
    b"tion", b"ment", b"ness", b"able", b"ing", b"est", b"ed", b"es", b"ly", b"er", b"al", b"s",
];


fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[inline(always)]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline(always)]
fn mix_hash(h: u32, v: u32) -> u32 {
    hash_u32(h.rotate_left(5).wrapping_mul(0x9E37_79B1) ^ v)
}

struct Tables {
    stretch: [i32; 4096],
    squash: [i32; 4096],
    nex: [[u8; 2]; 256],
    init_probs: [u32; 256],
}

impl Tables {
    fn new() -> Self {
        let mut stretch = [0i32; 4096];
        stretch[0] = -2047;
        for i in 1..4096 {
            let p = (i as f64) / 4096.0;
            let v = (256.0 * (p / (1.0 - p)).ln()).round() as i32;
            stretch[i] = v.clamp(-2047, 2047);
        }

        let mut squash = [0i32; 4096];
        for i in 0..4096 {
            let x = ((i as i32) - 2048) as f64 / 256.0;
            let p = 1.0 / (1.0 + (-x).exp());
            let v = (p * 4096.0).round() as i32;
            squash[i] = v.clamp(1, 4095);
        }

        let step = |mut n0: u16, mut n1: u16, bit: u8| -> (u16, u16) {
            if bit == 0 {
                if n1 > 1 {
                    n1 = 1 + (n1 >> 1);
                }
                n0 += 1;
            } else {
                if n0 > 1 {
                    n0 = 1 + (n0 >> 1);
                }
                n1 += 1;
            }
            while n0 + n1 > 34 {
                if n0 > 1 {
                    n0 = (n0 * 3) >> 2;
                }
                if n1 > 1 {
                    n1 = (n1 * 3) >> 2;
                }
                if n0 + n1 > 34 {
                    if n0 >= n1 && n0 > 1 {
                        n0 -= 1;
                    } else if n1 > 1 {
                        n1 -= 1;
                    } else {
                        break;
                    }
                }
            }
            (n0, n1)
        };

        let mut states: Vec<(u16, u16)> = Vec::with_capacity(256);
        let mut smap: HashMap<(u16, u16), u8> = HashMap::with_capacity(256);
        states.push((0, 0));
        smap.insert((0, 0), 0);

        let mut q_idx = 0usize;
        while q_idx < states.len() && states.len() < 256 {
            let (n0, n1) = states[q_idx];
            q_idx += 1;
            for b in 0..2u8 {
                let nxt = step(n0, n1, b);
                if !smap.contains_key(&nxt) && states.len() < 256 {
                    let id = states.len() as u8;
                    smap.insert(nxt, id);
                    states.push(nxt);
                }
            }
        }

        let mut nex = [[0u8; 2]; 256];
        let mut init_probs = [2048u32 << 10; 256];
        for (i, &(n0, n1)) in states.iter().enumerate() {
            let p12 = (((n1 as u32) * 2 + 1) * 4096) / ((n0 as u32 + n1 as u32) * 2 + 2);
            init_probs[i] = (p12.clamp(1, 4095)) << 20;
            for b in 0..2u8 {
                let (mut a, mut c) = step(n0, n1, b);
                while !smap.contains_key(&(a, c)) {
                    if a >= c && a > 1 {
                        a -= 1;
                    } else if c > 1 {
                        c -= 1;
                    } else {
                        a = 0;
                        c = 0;
                        break;
                    }
                }
                nex[i][b as usize] = smap[&(a, c)];
            }
        }

        Self {
            stretch,
            squash,
            nex,
            init_probs,
        }
    }

    #[inline(always)]
    fn squash_val(&self, x: i32) -> i32 {
        let idx = (x + 2048).clamp(0, 4095) as usize;
        self.squash[idx]
    }
}

struct StateMap {
    t: [u32; 256],
}

impl StateMap {
    fn new(init_probs: &[u32; 256]) -> Self {
        let mut t = [0u32; 256];
        t.copy_from_slice(init_probs);
        Self { t }
    }

    #[inline(always)]
    fn p(&self, state: u8) -> i32 {
        let v = unsafe { *self.t.get_unchecked(state as usize) };
        ((v >> 20) as i32).clamp(1, 4095)
    }

    #[inline(always)]
    fn update(&mut self, state: u8, bit: u8) {
        let slot = unsafe { self.t.get_unchecked_mut(state as usize) };
        let v = *slot;
        let mut cnt = (v & 1023) as i32;
        let p = (v >> 10) as i32;
        let target = (bit as i32) << 22;
        let delta = (target - p) / (cnt + 3);
        let new_p = (p + delta).clamp(1, (1 << 22) - 1) as u32;
        if cnt < 1020 {
            cnt += 1;
        }
        *slot = (new_p << 10) | (cnt as u32);
    }
}

/// Active Stage 2 STMP Wake-Chain (W_next) + J_base / Delta_morph index (Decision 3)
struct JBaseIndex {
    slots: [u16; 4096], // open-addressed exact/stem lookup -> 0=none, 1..=64=gist, 65..=1264=jbase
    // Flat-SIMD prefix buckets indexed by first 2 lowercase chars (26*26 = 676)
    prefix_lists: Vec<Vec<u16>>,
}

impl JBaseIndex {
    fn new() -> Self {
        let mut slots = [0u16; 4096];
        let mut prefix_lists = vec![Vec::new(); 26 * 26];

        let mut insert = |w: &[u8], id: u16| {
            let mut h = 0x811c_9dc5u32;
            for &b in w {
                h ^= b as u32;
                h = h.wrapping_mul(0x0100_0193);
            }
            let mut idx = (h as usize) & 4095;
            while slots[idx] != 0 {
                idx = (idx + 1) & 4095;
            }
            slots[idx] = id;

            if w.len() >= 2 && w[0].is_ascii_lowercase() && w[1].is_ascii_lowercase() {
                let b_idx = ((w[0] - b'a') as usize) * 26 + ((w[1] - b'a') as usize);
                if prefix_lists[b_idx].len() < 24 {
                    prefix_lists[b_idx].push(id);
                }
            }
        };

        for (i, &w) in GIST_64.iter().enumerate() {
            insert(w, (i + 1) as u16);
        }
        for (i, &w) in J_BASE_1200.iter().enumerate() {
            insert(w, (65 + i) as u16);
        }
        Self { slots, prefix_lists }
    }

    #[inline(always)]
    fn entry_bytes(id: u16) -> &'static [u8] {
        if id >= 1 && id <= 64 {
            GIST_64[(id - 1) as usize]
        } else if id >= 65 && id <= 1264 {
            J_BASE_1200[(id - 65) as usize]
        } else {
            b""
        }
    }

    #[inline(always)]
    fn lookup_exact(&self, w: &[u8]) -> u16 {
        let mut h = 0x811c_9dc5u32;
        for &b in w {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        let mut idx = (h as usize) & 4095;
        for _ in 0..16 {
            let id = self.slots[idx];
            if id == 0 {
                return 0;
            }
            let entry = Self::entry_bytes(id);
            if entry == w {
                return id;
            }
            idx = (idx + 1) & 4095;
        }
        0
    }

    /// Returns (jbase_id, delta_morph_code, sac_tier: 0=GIST, 1=J_BASE, 2=ANCHOR)
    #[inline(always)]
    fn classify_word(&self, low: &[u8]) -> (u16, u8, u8) {
        let id = self.lookup_exact(low);
        if id != 0 {
            let tier = if id <= 64 { 0 } else { 1 };
            return (id, 0, tier);
        }
        for (si, &suf) in SUFFIXES.iter().enumerate() {
            if low.len() > suf.len() + 2 && low.ends_with(suf) {
                let stem = &low[..low.len() - suf.len()];
                let sid = self.lookup_exact(stem);
                if sid != 0 {
                    let tier = if sid <= 64 { 0 } else { 1 };
                    return (sid, (si + 1) as u8, tier);
                }
            }
        }
        for (pi, &pre) in PREFIXES.iter().enumerate() {
            if low.len() > pre.len() + 2 && low.starts_with(pre) {
                let stem = &low[pre.len()..];
                let sid = self.lookup_exact(stem);
                if sid != 0 {
                    let tier = if sid <= 64 { 0 } else { 1 };
                    return (sid, (32 + pi + 1) as u8, tier);
                }
            }
        }
        (0, 0, 2)
    }

    /// Stage 2 STMP Wake-Chain (W_next): emit explicit next-bit probability (1..4095)
    /// from J_base + GIST_64 prefix matches, conditioned on partial bits of current byte.
    #[inline(always)]
    fn predict_next_bit(&self, word_prefix: &[u8], bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let plen = word_prefix.len();
        if plen < 2 || !word_prefix[0].is_ascii_lowercase() || !word_prefix[1].is_ascii_lowercase() {
            return (2048, 0);
        }
        let b_idx = ((word_prefix[0] - b'a') as usize) * 26 + ((word_prefix[1] - b'a') as usize);
        let cands = &self.prefix_lists[b_idx];
        if cands.is_empty() {
            return (2048, 0);
        }

        let shift = bpos + 1;
        let mask_prefix = if bpos == 7 { 0u8 } else { ctx_byte };
        let mut w0: i32 = 0;
        let mut w1: i32 = 0;
        let mut hits: i32 = 0;

        for &id in cands {
            let entry = Self::entry_bytes(id);
            if entry.len() < plen || &entry[..plen] != word_prefix {
                continue;
            }
            // Candidate next byte: either next letter of entry, or space dipole (32) if exact end
            let next_b = if entry.len() > plen {
                entry[plen]
            } else {
                b' '
            };
            if bpos < 7 && (next_b >> shift) != mask_prefix {
                continue;
            }
            let wt = if id <= 64 { 4 } else { 1 };
            if ((next_b >> bpos) & 1) != 0 {
                w1 += wt;
            } else {
                w0 += wt;
            }
            hits += 1;
        }

        if hits == 0 {
            return (2048, 0);
        }
        let tot = w0 + w1;
        let p = ((w1 * 4096 + (tot >> 1)) / tot).clamp(64, 4032);
        let conf = (hits.min(8) * 180).min(1200);
        (p, conf)
    }
}

/// Q1: Atomic SUDP-L Byte-Tree Slot (32 bytes, 24 bit-tree states, 1-Slot-Per-Byte)
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Slot {
    chk: u32,
    run_byte: u8,
    run_len: u8,
    last_byte: u8,
    _pad: u8,
    states: [u8; 24],
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            chk: 0,
            run_byte: 0,
            run_len: 0,
            last_byte: 0,
            _pad: 0,
            states: [0; 24],
        }
    }
}

/// Q3: 64-byte cache-line coalesced 4-slot bucket
#[derive(Clone, Copy, Default)]
#[repr(C, align(64))]
struct Bucket {
    slots: [Slot; 4],
}

struct ContextPool {
    buckets: Vec<Bucket>,
    mask: usize,
}

impl ContextPool {
    fn new(num_buckets: usize) -> Self {
        Self {
            buckets: vec![Bucket::default(); num_buckets],
            mask: num_buckets - 1,
        }
    }

    #[inline(always)]
    fn prefetch(&self, h: u32) {
        let b_idx = (h as usize) & self.mask;
        prefetch_read(self.buckets.as_ptr().wrapping_add(b_idx));
    }

    #[inline(always)]
    fn lookup_or_alloc(&mut self, h: u32) -> usize {
        let b_idx = (h as usize) & self.mask;
        let chk = h ^ 0xA5A5_5A5A;
        let bucket = &mut self.buckets[b_idx];
        let mut best_k = 0usize;
        let mut best_score = u16::MAX;

        for k in 0..4 {
            let s = &bucket.slots[k];
            if s.chk == chk {
                return (b_idx << 2) | k;
            }
            if s.chk == 0 && s.states[0] == 0 {
                best_k = k;
                break;
            }
            let score = (s.run_len as u16) * 4 + (s.states[0] as u16);
            if score < best_score {
                best_score = score;
                best_k = k;
            }
        }

        bucket.slots[best_k] = Slot {
            chk,
            run_byte: 0,
            run_len: 0,
            last_byte: 0,
            _pad: 0,
            states: [0; 24],
        };
        (b_idx << 2) | best_k
    }

    #[inline(always)]
    fn slot(&self, packed_idx: usize) -> &Slot {
        &self.buckets[packed_idx >> 2].slots[packed_idx & 3]
    }

    #[inline(always)]
    fn slot_mut(&mut self, packed_idx: usize) -> &mut Slot {
        &mut self.buckets[packed_idx >> 2].slots[packed_idx & 3]
    }

    fn occupancy_pct(&self) -> f64 {
        let mut used = 0usize;
        for b in &self.buckets {
            for s in &b.slots {
                if s.chk != 0 || s.states[0] != 0 {
                    used += 1;
                }
            }
        }
        (used as f64 * 100.0) / ((self.buckets.len() * 4) as f64)
    }
}

/// Q2: Causal Multi-Byte Word/Tag Prefix Continuation Trie (Flat-SIMD 3-way MTF)
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct TrieSlot {
    key: u32,
    b1: u8,
    c1: u8,
    b2: u8,
    c2: u8,
    b3: u8,
    c3: u8,
    _pad: [u8; 2],
}

const TRIE_SLOTS: usize = 1 << 18; // 262,144 slots = 4 MiB per shard
const TRIE_MASK: usize = TRIE_SLOTS - 1;

struct TrieShard {
    slots: Vec<TrieSlot>,
}

impl TrieShard {
    fn new() -> Self {
        Self {
            slots: vec![TrieSlot::default(); TRIE_SLOTS],
        }
    }

    #[inline(always)]
    fn predict(&self, cursor: u32, bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let idx = (cursor as usize) & TRIE_MASK;
        let s = self.slots[idx];
        if s.key != cursor || (s.c1 == 0 && s.c2 == 0 && s.c3 == 0) {
            return (2048, 0);
        }
        let shift = bpos + 1;
        let mut w0: i32 = 0;
        let mut w1: i32 = 0;
        let mut hits: i32 = 0;

        if s.c1 > 0 && (bpos == 7 || (s.b1 >> shift) == ctx_byte) {
            let wt = (s.c1 as i32) * 3;
            if ((s.b1 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c1 as i32;
        }
        if s.c2 > 0 && (bpos == 7 || (s.b2 >> shift) == ctx_byte) {
            let wt = (s.c2 as i32) * 2;
            if ((s.b2 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c2 as i32;
        }
        if s.c3 > 0 && (bpos == 7 || (s.b3 >> shift) == ctx_byte) {
            let wt = s.c3 as i32;
            if ((s.b3 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c3 as i32;
        }
        if w0 + w1 == 0 {
            return (2048, 0);
        }
        let tot = w0 + w1;
        let p = ((w1 * 4096 + (tot >> 1)) / tot).clamp(32, 4064);
        let conf = (hits.min(20) * 80).min(1500);
        (p, conf)
    }

    #[inline(always)]
    fn update(&mut self, cursor: u32, byte: u8) {
        let idx = (cursor as usize) & TRIE_MASK;
        let s = &mut self.slots[idx];
        if s.key != cursor {
            *s = TrieSlot {
                key: cursor,
                b1: byte,
                c1: 1,
                b2: 0,
                c2: 0,
                b3: 0,
                c3: 0,
                _pad: [0; 2],
            };
            return;
        }
        if s.b1 == byte {
            if s.c1 < 250 {
                s.c1 += 1;
            } else {
                s.c1 >>= 1;
                s.c2 = (s.c2 >> 1).max(1);
                s.c3 = (s.c3 >> 1).max(1);
            }
        } else if s.b2 == byte {
            if s.c2 < 250 {
                s.c2 += 1;
            }
            if s.c2 > s.c1 {
                core::mem::swap(&mut s.b1, &mut s.b2);
                core::mem::swap(&mut s.c1, &mut s.c2);
            }
        } else if s.b3 == byte {
            if s.c3 < 250 {
                s.c3 += 1;
            }
            if s.c3 > s.c2 {
                core::mem::swap(&mut s.b2, &mut s.b3);
                core::mem::swap(&mut s.c2, &mut s.c3);
            }
        } else if s.c3 <= 1 {
            s.b3 = byte;
            s.c3 = 1;
        } else {
            s.c3 -= 1;
        }
    }
}

/// Indirect Context Model (ICM): Flat-SIMD 2-level O(1) VSH bit-history table
struct IndirectModel {
    idx_table: Vec<u16>,
    idx_mask: usize,
    bit_states: Vec<u8>,
    state_mask: usize,
    sm: StateMap,
    cur_cell: usize,
}

impl IndirectModel {
    fn new(init_probs: &[u32; 256], idx_pow: u32) -> Self {
        let idx_len = 1usize << idx_pow;
        let state_len = 65_536 * 8;
        Self {
            idx_table: vec![0u16; idx_len],
            idx_mask: idx_len - 1,
            bit_states: vec![0u8; state_len],
            state_mask: state_len - 1,
            sm: StateMap::new(init_probs),
            cur_cell: 0,
        }
    }

    #[inline(always)]
    fn prepare(&mut self, h: u32, bpos: usize, ctx_byte: u8) {
        let tag = self.idx_table[(h as usize) & self.idx_mask] as usize;
        let sub = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        self.cur_cell = ((tag << 8) | sub) & self.state_mask;
    }

    #[inline(always)]
    fn predict(&self) -> i32 {
        self.sm.p(self.bit_states[self.cur_cell])
    }

    #[inline(always)]
    fn update(&mut self, bit: u8, nex: &[[u8; 2]; 256]) {
        let st = self.bit_states[self.cur_cell];
        self.sm.update(st, bit);
        self.bit_states[self.cur_cell] = nex[st as usize][bit as usize];
    }

    #[inline(always)]
    fn finish_byte(&mut self, h: u32, byte: u8) {
        let slot = &mut self.idx_table[(h as usize) & self.idx_mask];
        *slot = (*slot << 8) | (byte as u16);
    }
}

/// Q2: Rolling 16M-State DMC Wake-Chain with Stage 10 Cognopoptosis Saturation Reset
const DMC_MAX_STATES: usize = 16_777_216;
const DMC_CLONE_THRESH: u16 = 5;
const DMC_SAT_BUDGET_BITS: u32 = 4_000_000;

struct DmcModel {
    next0: Vec<u32>,
    next1: Vec<u32>,
    c0: Vec<u16>,
    c1: Vec<u16>,
    num_states: usize,
    cur: usize,
    sat_bits: u32,
}

impl DmcModel {
    fn new() -> Self {
        let mut m = Self {
            next0: vec![0u32; DMC_MAX_STATES],
            next1: vec![0u32; DMC_MAX_STATES],
            c0: vec![1u16; DMC_MAX_STATES],
            c1: vec![1u16; DMC_MAX_STATES],
            num_states: 256,
            cur: 1,
            sat_bits: 0,
        };
        m.seed_root();
        m
    }

    fn seed_root(&mut self) {
        for i in 0..256 {
            let b0 = ((i << 1) | 0) & 255;
            let b1 = ((i << 1) | 1) & 255;
            self.next0[i] = b0 as u32;
            self.next1[i] = b1 as u32;
            self.c0[i] = 2;
            self.c1[i] = 2;
        }
        self.num_states = 256;
        self.cur = 1;
        self.sat_bits = 0;
    }

    #[inline(always)]
    fn predict(&self) -> i32 {
        let n0 = self.c0[self.cur] as i32;
        let n1 = self.c1[self.cur] as i32;
        ((n1 * 4096) / (n0 + n1)).clamp(1, 4095)
    }

    #[inline(always)]
    fn update(&mut self, bit: u8) {
        let s = self.cur;
        let nxt = if bit != 0 {
            self.c1[s] = self.c1[s].saturating_add(1);
            if self.c1[s] > 4095 {
                self.c0[s] = (self.c0[s] >> 1).max(1);
                self.c1[s] = (self.c1[s] >> 1).max(1);
            }
            self.next1[s] as usize
        } else {
            self.c0[s] = self.c0[s].saturating_add(1);
            if self.c0[s] > 4095 {
                self.c0[s] = (self.c0[s] >> 1).max(1);
                self.c1[s] = (self.c1[s] >> 1).max(1);
            }
            self.next0[s] as usize
        };

        let tot = self.c0[nxt] + self.c1[nxt];
        let trans_cnt = if bit != 0 { self.c1[s] } else { self.c0[s] };
        if self.num_states < DMC_MAX_STATES
            && trans_cnt > DMC_CLONE_THRESH
            && tot > trans_cnt.saturating_add(DMC_CLONE_THRESH)
        {
            let clone = self.num_states;
            self.num_states += 1;
            self.next0[clone] = self.next0[nxt];
            self.next1[clone] = self.next1[nxt];
            let ratio_num = trans_cnt as u32;
            let ratio_den = (tot as u32).max(1);
            let nc0 = ((self.c0[nxt] as u32 * ratio_num) / ratio_den).max(1) as u16;
            let nc1 = ((self.c1[nxt] as u32 * ratio_num) / ratio_den).max(1) as u16;
            self.c0[clone] = nc0;
            self.c1[clone] = nc1;
            self.c0[nxt] = self.c0[nxt].saturating_sub(nc0).max(1);
            self.c1[nxt] = self.c1[nxt].saturating_sub(nc1).max(1);
            if bit != 0 {
                self.next1[s] = clone as u32;
            } else {
                self.next0[s] = clone as u32;
            }
            self.cur = clone;
        } else {
            self.cur = nxt;
            if self.num_states >= DMC_MAX_STATES {
                self.sat_bits += 1;
                if self.sat_bits >= DMC_SAT_BUDGET_BITS {
                    self.seed_root();
                }
            }
        }
    }
}

/// Q2: Dynamic-Order Byte PPM-D Escape Predictor with Exclusion (O8 -> O6 -> O5 -> O4 -> O3 -> O2 -> O1)
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct PpmSlot {
    tag: u32,
    b1: u8,
    c1: u8,
    b2: u8,
    c2: u8,
    esc: u8,
    _pad: [u8; 3],
}

const PPM_SLOTS: usize = 1 << 22; // 4M slots * 12B = 48 MiB
const PPM_MASK: usize = PPM_SLOTS - 1;

struct PpmModel {
    slots: Vec<PpmSlot>,
}

impl PpmModel {
    fn new() -> Self {
        Self {
            slots: vec![PpmSlot::default(); PPM_SLOTS],
        }
    }

    #[inline(always)]
    fn prefetch(&self, keys: [u32; 7]) {
        for &k in &keys {
            prefetch_read(self.slots.as_ptr().wrapping_add((k as usize) & PPM_MASK));
        }
    }

    #[inline(always)]
    fn query_slot(&self, key: u32, bpos: usize, ctx_byte: u8, excl_b1: u8, excl_b2: u8) -> (i32, i32, u8, u8) {
        let s = self.slots[(key as usize) & PPM_MASK];
        if s.tag != key || (s.c1 == 0 && s.c2 == 0) {
            return (2048, 0, excl_b1, excl_b2);
        }
        let shift = bpos + 1;
        let mut w0: i32 = 0;
        let mut w1: i32 = 0;
        let mut hits: i32 = 0;
        if s.c1 > 0 && s.b1 != excl_b1 && s.b1 != excl_b2 && (bpos == 7 || (s.b1 >> shift) == ctx_byte) {
            let wt = (s.c1 as i32) * 2;
            if ((s.b1 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c1 as i32;
        }
        if s.c2 > 0 && s.b2 != excl_b1 && s.b2 != excl_b2 && (bpos == 7 || (s.b2 >> shift) == ctx_byte) {
            let wt = s.c2 as i32;
            if ((s.b2 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c2 as i32;
        }
        if w0 + w1 == 0 {
            return (2048, 0, s.b1, s.b2);
        }
        let tot = w0 + w1;
        let p = ((w1 * 4096 + (tot >> 1)) / tot).clamp(32, 4064);
        let esc_den = (hits + (s.esc as i32)).max(1);
        let conf = ((hits.min(16) * 90 * hits) / esc_den).min(1440);
        (p, conf, s.b1, s.b2)
    }

    #[inline(always)]
    fn predict(&self, keys: [u32; 7], bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let mut eb1 = 0u8;
        let mut eb2 = 0u8;
        let mut acc_p: i64 = 0;
        let mut acc_w: i64 = 0;
        let order_weights: [i64; 7] = [16, 14, 12, 10, 8, 6, 4];
        for (idx, &k) in keys.iter().enumerate() {
            let (p, c, nb1, nb2) = self.query_slot(k, bpos, ctx_byte, eb1, eb2);
            if c > 0 {
                let w = (c as i64) * order_weights[idx];
                acc_p += (p as i64) * w;
                acc_w += w;
                if c >= 512 && idx <= 2 {
                    break;
                }
            }
            if nb1 != 0 { eb1 = nb1; }
            if nb2 != 0 { eb2 = nb2; }
        }
        if acc_w == 0 {
            return (2048, 0);
        }
        let p_final = ((acc_p + (acc_w >> 1)) / acc_w).clamp(16, 4080) as i32;
        let conf = ((acc_w >> 4).min(1440)) as i32;
        (p_final, conf)
    }

    #[inline(always)]
    fn update_slot(&mut self, key: u32, byte: u8) {
        let s = &mut self.slots[(key as usize) & PPM_MASK];
        if s.tag != key {
            *s = PpmSlot { tag: key, b1: byte, c1: 1, b2: 0, c2: 0, esc: 1, _pad: [0; 3] };
            return;
        }
        if s.b1 == byte {
            if s.c1 < 250 { s.c1 += 1; } else { s.c1 >>= 1; s.c2 = (s.c2 >> 1).max(1); s.esc = (s.esc >> 1).max(1); }
        } else if s.b2 == byte {
            if s.c2 < 250 { s.c2 += 1; }
            if s.c2 > s.c1 {
                core::mem::swap(&mut s.b1, &mut s.b2);
                core::mem::swap(&mut s.c1, &mut s.c2);
            }
        } else {
            if s.esc < 250 { s.esc += 1; }
            if s.c2 <= 1 {
                s.b2 = byte;
                s.c2 = 1;
            } else {
                s.c2 -= 1;
            }
        }
    }

    #[inline(always)]
    fn update(&mut self, keys: [u32; 7], byte: u8) {
        for &k in &keys {
            self.update_slot(k, byte);
        }
    }
}

struct Apm {
    t: Vec<u16>,
    len: usize,
}

impl Apm {
    fn new(contexts: usize) -> Self {
        let mut t = vec![0u16; contexts * 33];
        for c in 0..contexts {
            for j in 0..33 {
                let x = ((j as i32) - 16) as f64 * (4096.0 / 32.0) / 256.0;
                let p = 1.0 / (1.0 + (-x).exp());
                let v = (p * 65536.0).round() as i32;
                t[c * 33 + j] = v.clamp(16, 65519) as u16;
            }
        }
        Self { t, len: contexts }
    }

    #[inline(always)]
    fn predict(&self, ctx: usize, pr_stretched: i32) -> (i32, usize, i32) {
        let scaled = (pr_stretched + 2048).clamp(0, 4095);
        let j = ((scaled * 32) >> 12).clamp(0, 31) as usize;
        let frac = (scaled * 32) & 4095;
        let c = if ctx < self.len { ctx } else { ctx % self.len };
        let base = c * 33 + j;
        let p0 = self.t[base] as i32;
        let p1 = self.t[base + 1] as i32;
        let p16 = p0 + (((p1 - p0) * frac) >> 12);
        ((p16 >> 4).clamp(1, 4095), base, frac)
    }

    #[inline(always)]
    fn update(&mut self, base: usize, frac: i32, bit: u8, rate: i32) {
        let target = if bit != 0 { 65535i32 } else { 0i32 };
        let g = (4096 - frac) >> 4;
        let d0 = ((target - self.t[base] as i32) * g) >> (8 + rate);
        let d1 = ((target - self.t[base + 1] as i32) * (256 - g)) >> (8 + rate);
        self.t[base] = (self.t[base] as i32 + d0).clamp(16, 65519) as u16;
        self.t[base + 1] = (self.t[base + 1] as i32 + d1).clamp(16, 65519) as u16;
    }
}

struct Predictor {
    tables: Tables,
    jbase_idx: JBaseIndex,

    // Q3: 256 MiB Prose Pool + Isolated 64 MiB Structural Pool (64B cache-aligned)
    pool_prose: ContextPool,
    pool_struct: ContextPool,
    cur_is_struct: bool,
    state_maps: Vec<StateMap>,

    // Soft Q[x] Isolation: Order-0 & Order-1 globally shared at J_self somatic core
    c0: [u8; 256],
    c1: Vec<u8>,
    sm0: StateMap,
    sm1: StateMap,

    // Q2: Causal Multi-Byte Prefix Continuation Trie Shards (Prose, Struct, Meta)
    trie_prose: TrieShard,
    trie_struct: TrieShard,
    trie_meta: TrieShard,
    trie_cursor: u32,

    // 5 Indirect Context Models + Rolling 16M DMC + Variable-Order PPM Wake-Chain
    icm1: IndirectModel,    // Order-3 byte
    icm2: IndirectModel,    // Word-prefix / Q[x] tag
    icm_o4: IndirectModel,  // Order-4 byte
    icm_o6: IndirectModel,  // Order-6 byte
    icm_wbi: IndirectModel, // Word-Bigram
    dmc: DmcModel,
    ppm: PpmModel,

    // Q4: Causal Prefix-Only H_para (N-1) Structural Residual Shard
    hpara_shard: TrieShard,
    hpara_key: u32,
    para_hash: u32,
    para_len: u16,

    // Q3: 4-Cursor MatchModel (Cursor0=Long, Cursor1=Short, Cursor2=CaseFold, Cursor3=WordAligned)
    history: Vec<u8>,
    match_t3: Vec<u32>,
    match_t4: Vec<[u32; 2]>,
    match_t6: Vec<[u32; 2]>,
    match_t8: Vec<[u32; 4]>,
    match_t12: Vec<[u32; 4]>,
    match_t16: Vec<[u32; 2]>,
    match_t24: Vec<[u32; 2]>,
    match_cf_t8: Vec<[u32; 2]>,
    match_word_t: Vec<[u32; 2]>,
    match_pos: usize,
    match_len: usize,
    match1_pos: usize,
    match1_len: usize,
    match_cf_pos: usize,
    match_cf_len: usize,
    match_w_pos: usize,
    match_w_len: usize,

    // Byte & Micro-ULRI history
    b1: u8,
    b2: u8,
    b3: u8,
    b4: u8,
    b5: u8,
    b6: u8,
    b7: u8,
    b8: u8,
    roll12: u32,
    roll14_sparse: u32,

    // D3: SUDP-L Dipoles + Word Chains + Sparse Capitalized-Word & Sentence-Start State
    word0: u32,
    word1: u32,
    word2: u32,
    word3: u32,
    cap_word0: u32,
    cap_word1: u32,
    cap_word2: u32,
    word_case_mask: u32,
    word_starts_upper: u8,
    sent_start: u8,
    word_len: u8,
    prev_punct: u8,
    dipole_type: u8,

    cur_word_buf: [u8; 32],
    cur_word_len: usize,
    cur_jbase_id: u16,
    prev_jbase_id: u16,
    cur_delta_morph: u8,
    cur_sac_tier: u8,

    // D1: Bounded Q[x] 5-Mode structural state + Pipe-Split Link & INTERWIKI_META isolation
    q_mode: u8,
    xml_in_tag: u8,
    xml_tag_hash: u32,
    tmpl_depth: u8,
    link_depth: u8,
    link_after_pipe: u8,
    interwiki_meta: u8,
    in_num_run: u8,
    line_col: u16,

    // Per-byte cached slots & ICM hashes
    base_hashes: [u32; NUM_HASH_MODELS],
    base_slots: [usize; NUM_HASH_MODELS],
    cur_slots: [usize; NUM_HASH_MODELS],
    icm1_hash: u32,
    icm2_hash: u32,
    icm_o4_hash: u32,
    icm_o6_hash: u32,
    icm_wbi_hash: u32,

    // Layer 1 Parallel DCC Worker Weights (5-mode isolated contexts)
    w1a: Vec<[i32; W1A_INPUTS]>,
    w1b: Vec<[i32; W1B_INPUTS]>,
    w1c: Vec<[i32; W1C_INPUTS]>,
    w1d: Vec<[i32; W1D_INPUTS]>,

    // D4: 8-Perspective Parallel Layer-2 DCC Arbiter (+word-gap & +trie-state)
    w2_b1: Vec<[i32; L2_INPUTS]>,     // 256 contexts
    w2_qmode: Vec<[i32; L2_INPUTS]>,  // 40 contexts
    w2_match: Vec<[i32; L2_INPUTS]>,  // 32 contexts
    w2_word: Vec<[i32; L2_INPUTS]>,   // 48 contexts
    w2_punct: Vec<[i32; L2_INPUTS]>,  // 256 contexts
    w2_col: Vec<[i32; L2_INPUTS]>,    // 64 contexts
    w2_wgap: Vec<[i32; L2_INPUTS]>,   // 64 contexts (word1 ^ word2)
    w2_trie: Vec<[i32; L2_INPUTS]>,   // 80 contexts (trie_active * 40 + q_mode * 8 + bpos)

    // Dual APMs + Q2: 3-Stage Cascaded SSE Chain
    apm1: Apm,
    apm2: Apm,
    sse1: Apm,
    sse2: Apm,
    sse3: Apm,
    sse4: Apm,
    sse5: Apm,
}


#[derive(Copy, Clone)]
struct SendPtr<T>(*const T);
unsafe impl<T> Send for SendPtr<T> {}
unsafe impl<T> Sync for SendPtr<T> {}
impl<T> Copy for SendPtr<T> {}
impl<T> Clone for SendPtr<T> {
    fn clone(&self) -> Self { *self }
}
impl<T> SendPtr<T> {
    #[inline(always)]
    fn get(self) -> *const T { self.0 }
}

#[repr(align(64))]
struct AlignedAtomicU64(AtomicU64);

struct SyncSlot<T>(UnsafeCell<T>);
unsafe impl<T: Send> Sync for SyncSlot<T> {}

#[repr(align(64))]
#[derive(Default)]
struct MtTaskInput {
    bpos: usize,
    ctx_byte: u8,
    mcxt: usize,
    hm_l: [i32; NUM_HASH_MODELS],
    hm_r: [i32; NUM_HASH_MODELS],
}

#[repr(align(64))]
struct Out1A {
    l0: i32,
    l1: i32,
    l_ppm: i32,
    ppm_conf: i32,
    x1a: [i32; W1A_INPUTS],
    l1a: i32,
}

impl Default for Out1A {
    fn default() -> Self {
        Self { l0: 0, l1: 0, l_ppm: 0, ppm_conf: 0, x1a: [0; W1A_INPUTS], l1a: 0 }
    }
}

#[repr(align(64))]
struct Out1B {
    l_stmp: i32,
    l_trie: i32,
    trie_conf: i32,
    x1b: [i32; W1B_INPUTS],
    l1b: i32,
}

impl Default for Out1B {
    fn default() -> Self {
        Self { l_stmp: 0, l_trie: 0, trie_conf: 0, x1b: [0; W1B_INPUTS], l1b: 0 }
    }
}

#[repr(align(64))]
struct Out1C {
    l_icm_o6: i32,
    l_dmc: i32,
    l_hpara: i32,
    x1c: [i32; W1C_INPUTS],
    l1c: i32,
}

impl Default for Out1C {
    fn default() -> Self {
        Self { l_icm_o6: 0, l_dmc: 0, l_hpara: 0, x1c: [0; W1C_INPUTS], l1c: 0 }
    }
}

struct MtShared {
    req_seq: AlignedAtomicU64,
    done_1a: AlignedAtomicU64,
    done_1b: AlignedAtomicU64,
    done_1c: AlignedAtomicU64,
    task: SyncSlot<MtTaskInput>,
    out_1a: SyncSlot<Out1A>,
    out_1b: SyncSlot<Out1B>,
    out_1c: SyncSlot<Out1C>,
}

impl MtShared {
    fn new() -> Self {
        Self {
            req_seq: AlignedAtomicU64(AtomicU64::new(0)),
            done_1a: AlignedAtomicU64(AtomicU64::new(0)),
            done_1b: AlignedAtomicU64(AtomicU64::new(0)),
            done_1c: AlignedAtomicU64(AtomicU64::new(0)),
            task: SyncSlot(UnsafeCell::new(MtTaskInput::default())),
            out_1a: SyncSlot(UnsafeCell::new(Out1A::default())),
            out_1b: SyncSlot(UnsafeCell::new(Out1B::default())),
            out_1c: SyncSlot(UnsafeCell::new(Out1C::default())),
        }
    }
}

#[inline(always)]
fn wait_seq(flag: &AtomicU64, target: u64) -> u64 {
    let mut spins = 0u32;
    loop {
        let v = flag.load(Ordering::Acquire);
        if v >= target {
            return v;
        }
        spins += 1;
        if spins < 256 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
}

impl Predictor {
    fn new(expected_len: usize) -> Self {
        let tables = Tables::new();
        let mut state_maps = Vec::with_capacity(NUM_HASH_MODELS);
        for _ in 0..NUM_HASH_MODELS {
            state_maps.push(StateMap::new(&tables.init_probs));
        }

        Self {
            tables: Tables::new(),
            jbase_idx: JBaseIndex::new(),
            pool_prose: ContextPool::new(PROSE_BUCKETS),
            pool_struct: ContextPool::new(STRUCT_BUCKETS),
            cur_is_struct: false,
            state_maps,
            c0: [0u8; 256],
            c1: vec![0u8; 65_536],
            sm0: StateMap::new(&tables.init_probs),
            sm1: StateMap::new(&tables.init_probs),
            trie_prose: TrieShard::new(),
            trie_struct: TrieShard::new(),
            trie_meta: TrieShard::new(),
            trie_cursor: 1,
            icm1: IndirectModel::new(&tables.init_probs, 20),
            icm2: IndirectModel::new(&tables.init_probs, 20),
            icm_o4: IndirectModel::new(&tables.init_probs, 20),
            icm_o6: IndirectModel::new(&tables.init_probs, 21),
            icm_wbi: IndirectModel::new(&tables.init_probs, 20),
            dmc: DmcModel::new(),
            ppm: PpmModel::new(),
            hpara_shard: TrieShard::new(),
            hpara_key: 0,
            para_hash: 0x5151_5151,
            para_len: 0,
            history: Vec::with_capacity(expected_len.min(105_000_000)),
            match_t3: vec![0u32; 1 << 20],
            match_t4: vec![[0u32; 2]; 1 << 21],
            match_t6: vec![[0u32; 2]; 1 << 20],
            match_t8: vec![[0u32; 4]; 1 << 20],
            match_t12: vec![[0u32; 4]; 1 << 20],
            match_t16: vec![[0u32; 2]; 1 << 20],
            match_t24: vec![[0u32; 2]; 1 << 19],
            match_cf_t8: vec![[0u32; 2]; 1 << 20],
            match_word_t: vec![[0u32; 2]; 1 << 20],
            match_pos: 0,
            match_len: 0,
            match1_pos: 0,
            match1_len: 0,
            match_cf_pos: 0,
            match_cf_len: 0,
            match_w_pos: 0,
            match_w_len: 0,
            b1: 0,
            b2: 0,
            b3: 0,
            b4: 0,
            b5: 0,
            b6: 0,
            b7: 0,
            b8: 0,
            roll12: 0,
            roll14_sparse: 0,
            word0: 0,
            word1: 0,
            word2: 0,
            word3: 0,
            cap_word0: 0,
            cap_word1: 0,
            cap_word2: 0,
            word_case_mask: 0,
            word_starts_upper: 0,
            sent_start: 1,
            word_len: 0,
            prev_punct: 0,
            dipole_type: 0,
            cur_word_buf: [0u8; 32],
            cur_word_len: 0,
            cur_jbase_id: 0,
            prev_jbase_id: 0,
            cur_delta_morph: 0,
            cur_sac_tier: 2,
            q_mode: 0,
            xml_in_tag: 0,
            xml_tag_hash: 0,
            tmpl_depth: 0,
            link_depth: 0,
            link_after_pipe: 0,
            interwiki_meta: 0,
            in_num_run: 0,
            line_col: 0,
            base_hashes: [0; NUM_HASH_MODELS],
            base_slots: [0; NUM_HASH_MODELS],
            cur_slots: [0; NUM_HASH_MODELS],
            icm1_hash: 0,
            icm2_hash: 0,
            icm_o4_hash: 0,
            icm_o6_hash: 0,
            icm_wbi_hash: 0,
            w1a: vec![[256i32; W1A_INPUTS]; NUM_MIXER_CONTEXTS],
            w1b: vec![[256i32; W1B_INPUTS]; NUM_MIXER_CONTEXTS],
            w1c: vec![[256i32; W1C_INPUTS]; NUM_MIXER_CONTEXTS],
            w1d: vec![[256i32; W1D_INPUTS]; NUM_MIXER_CONTEXTS],
            w2_b1: vec![[256i32; L2_INPUTS]; 256],
            w2_qmode: vec![[256i32; L2_INPUTS]; 40],
            w2_match: vec![[256i32; L2_INPUTS]; 32],
            w2_word: vec![[256i32; L2_INPUTS]; 48],
            w2_punct: vec![[256i32; L2_INPUTS]; 256],
            w2_col: vec![[256i32; L2_INPUTS]; 64],
            w2_wgap: vec![[256i32; L2_INPUTS]; 64],
            w2_trie: vec![[256i32; L2_INPUTS]; 80],
            apm1: Apm::new(65_536),
            apm2: Apm::new(NUM_Q_MODES * 4_096),
            sse1: Apm::new(10_240),
            sse2: Apm::new(16_384),
            sse3: Apm::new(8_192),
            sse4: Apm::new(65_536),
            sse5: Apm::new(131_072),
        }
    }

    #[inline(always)]
    fn norm_ulri(b: u8) -> u32 {
        if b.is_ascii_alphabetic() {
            (b | 32) as u32
        } else if b == b' ' || b == b'\n' || b == b'\t' {
            32
        } else if b == b'_' || b == b'-' {
            95
        } else {
            b as u32
        }
    }

    #[inline(always)]
    fn compute_base_hashes(&mut self) {
        let salt = MODE_SALTS[self.q_mode as usize];
        let b1 = self.b1 as u32;
        let b2 = self.b2 as u32;
        let b3 = self.b3 as u32;
        let b4 = self.b4 as u32;
        let b5 = self.b5 as u32;
        let b6 = self.b6 as u32;
        let b7 = self.b7 as u32;
        let b8 = self.b8 as u32;

        // 0..6: Soft Q[x] byte contexts
        let h2 = hash_u32(((b2 << 8) | b1) ^ 0x1001_0001);
        let h3 = mix_hash(h2, b3 ^ 0x2002_0002);
        let h4 = mix_hash(h3, b4 ^ 0x3003_0003);
        let h5 = mix_hash(h4, b5 ^ salt ^ 0x4004_0004);
        let h6 = mix_hash(h5, b6 ^ 0x5005_0005);
        let h8 = mix_hash(mix_hash(h6, b7), b8 ^ 0x6006_0006);
        let h12 = hash_u32(self.roll12 ^ salt ^ 0x7007_0007);

        // 7..8: Sparse skip contexts
        let hs1 = hash_u32(((b4 << 8) | b2) ^ 0x8008_0008);
        let hs2 = hash_u32(((b3 << 8) | b1) ^ 0x9009_0009);

        // 9..10: 3- and 5-char Micro-ULRI harmonic windows (D2: pruned redundant ulri4)
        let u1 = Self::norm_ulri(self.b1);
        let u2 = Self::norm_ulri(self.b2);
        let u3 = Self::norm_ulri(self.b3);
        let u4 = Self::norm_ulri(self.b4);
        let u5 = Self::norm_ulri(self.b5);
        let ulri3 = hash_u32(((u3 << 16) | (u2 << 8) | u1) ^ salt ^ 0xA00A_000A);
        let ulri5 = mix_hash(mix_hash(ulri3, u4 ^ 0xB00B_000B), u5 ^ 0xB11B_111B);

        // 11..17: D3 Sparse Word & Case DCCs + O1..O3 Word Chains + J_base (D2: pruned hw4, hw5)
        let hw0 = hash_u32(self.word0 ^ salt ^ ((self.dipole_type as u32) << 24) ^ 0xC00C_000C);
        let hw1 = mix_hash(hw0, self.word1 ^ 0xD00D_000D);
        let hw2 = mix_hash(hw1, self.word2 ^ 0xE00E_000E);
        let hw3 = mix_hash(hw2, self.word3 ^ 0xF11F_111F);
        let hw_case = mix_hash(
            hash_u32(self.word0 ^ self.cap_word1 ^ 0xCEEE_AAAA),
            ((self.word_case_mask & 0xFF) << 8)
                | ((self.word_starts_upper as u32) << 6)
                | (self.word_len.min(31) as u32),
        );
        let hw_cap_gap = mix_hash(
            hash_u32(self.cap_word0 ^ self.cap_word2 ^ 0xDEAD_BEEF),
            ((self.sent_start as u32) << 16) | ((self.line_col.min(127) as u32) << 8) | b1,
        );
        let hjbase = hash_u32(
            (((self.cur_jbase_id as u32) << 16)
                | ((self.cur_delta_morph as u32) << 8)
                | ((self.cur_sac_tier as u32) << 5)
                | (self.word_len.min(31) as u32))
                ^ salt
                ^ (self.word0 & 0xFFFF),
        );

        // 18..20 (indices 17..19): Structural Q[x], Positional & Sparse Order-10 (D2: pruned h14_sparse)
        let hstruct = mix_hash(
            self.xml_tag_hash ^ salt,
            ((self.tmpl_depth as u32) << 16)
                | ((self.link_depth as u32) << 12)
                | ((self.xml_in_tag as u32) << 8)
                | ((self.interwiki_meta as u32) << 9)
                | b1,
        );
        let hpos = hash_u32(
            (((self.line_col.min(127) as u32) << 16)
                | ((self.sent_start as u32) << 15)
                | ((self.prev_punct as u32) << 8)
                | b1)
                ^ (b2 << 20)
                ^ salt,
        );
        let h10_sparse = mix_hash(h6, ((b8 << 8) | (self.roll12 & 0xFF)) ^ salt ^ 0x55AA_1010);

        // 5 ICM hashes
        self.icm1_hash = hash_u32(((b3 << 16) | (b2 << 8) | b1) ^ 0x4242_1337);
        self.icm2_hash = mix_hash(hw0, ((self.xml_tag_hash & 0xFF) << 8) | b1);
        self.icm_o4_hash = hash_u32(((b4 << 24) | (b3 << 16) | (b2 << 8) | b1) ^ 0x7711_4499);
        self.icm_o6_hash = mix_hash(self.icm_o4_hash, ((b6 << 8) | b5) ^ salt);
        self.icm_wbi_hash = mix_hash(hash_u32(self.word1), self.word0 ^ (b1 << 24));

        // 20 models total:
        // 0..10 (11): h2, h3, h4, h5, h6, h8, h12, hs1, hs2, ulri3, ulri5
        // 11..17 (7): hw0, hw1, hw2, hw3, hw_case, hw_cap_gap, hjbase
        // 18..19 (2): hstruct, hpos  (+ h10_sparse? Wait: count = 11 + 7 + 2 = 20! Where is h10_sparse?)
        // Let's keep 20 total by folding hpos or dropping hs2? No, let's check:
        // 0..8: h2, h3, h4, h5, h6, h8, h12, hs1, hs2 (9)
        // 9..10: ulri3, ulri5 (2) -> 11
        // 11..16: hw0, hw1, hw2, hw_case, hw_cap_gap, hjbase (6) -> 17 (pruned hw3 too? No, hw3 was kept, hs2 or ulri3? Let's check: 9+2+7+3 = 21. If we prune hs2 OR hw3, we get 20.)
        // Let's keep hw0, hw1, hw2, hw_case, hw_cap_gap, hjbase (6) + hstruct, hpos, h10_sparse (3) = 11 + 6 + 3 = 20!
        let _ = hw3;
        self.base_hashes = [
            h2, h3, h4, h5, h6, h8, h12, hs1, hs2, ulri3, ulri5, // 0..10
            hw0, hw1, hw2, hw_case, hw_cap_gap, hjbase,           // 11..16
            hstruct, hpos, h10_sparse,                            // 17..19
        ];
    }

    #[inline(always)]
    fn prepare_bit(&mut self, bpos: usize, ctx_byte: u8) {
        if bpos == 7 {
            self.cur_is_struct =
                self.q_mode == 1 || self.q_mode == 2 || self.q_mode == 4 || self.interwiki_meta != 0;
            self.compute_base_hashes();
            self.hpara_key = mix_hash(
                self.para_hash ^ ((self.q_mode as u32) << 24),
                ((self.b2 as u32) << 8) | (self.b1 as u32),
            );
            let pool = if self.cur_is_struct {
                &mut self.pool_struct
            } else {
                &mut self.pool_prose
            };
            for m in 0..NUM_HASH_MODELS {
                pool.prefetch(self.base_hashes[m] ^ 0x1111_1111);
            }
            for m in 0..NUM_HASH_MODELS {
                let slot = pool.lookup_or_alloc(self.base_hashes[m] ^ 0x1111_1111);
                self.base_slots[m] = slot;
                self.cur_slots[m] = slot;
            }
        }
        self.icm1.prepare(self.icm1_hash, bpos, ctx_byte);
        self.icm2.prepare(self.icm2_hash, bpos, ctx_byte);
        self.icm_o4.prepare(self.icm_o4_hash, bpos, ctx_byte);
        self.icm_o6.prepare(self.icm_o6_hash, bpos, ctx_byte);
        self.icm_wbi.prepare(self.icm_wbi_hash, bpos, ctx_byte);
    }

    /// Q1: 24-state atomic byte bit-tree indexing inside a single slot (zero bpos 4/1 re-probes)
    #[inline(always)]
    fn local_node(bpos: usize, ctx_byte: u8) -> usize {
        match bpos {
            7 => 0,
            6 => 1 + ((ctx_byte & 1) as usize),
            5 => 3 + ((ctx_byte & 3) as usize),
            4 => 7 + ((ctx_byte & 7) as usize),
            3 => 15 + (((ctx_byte & 3) ^ ((ctx_byte >> 2) & 3)) as usize),
            2 => 19 + (((ctx_byte ^ (ctx_byte >> 2)) & 1) as usize),
            1 => 21 + ((ctx_byte & 1) as usize),
            0 => 23,
            _ => 0,
        }
    }

    #[inline(always)]
    fn mixer_context(&self, bpos: usize) -> usize {
        let match_tier = if self.match_len == 0 {
            0
        } else if self.match_len < 8 {
            1
        } else if self.match_len < 32 {
            2
        } else {
            3
        };
        let sac_or_class = if self.cur_sac_tier < 2 {
            self.cur_sac_tier as usize
        } else if self.b1.is_ascii_uppercase() || self.b1.is_ascii_digit() {
            2
        } else {
            3
        };
        let rep = if self.b1 == self.b2 { 1 } else { 0 };
        let local = (bpos << 5) | (match_tier << 3) | (sac_or_class << 1) | rep;
        (self.q_mode as usize) * 256 + local
    }

    #[inline(always)]
    fn dot_mix<const N: usize>(x: &[i32; N], w: &[i32; N]) -> i32 {
        let mut s0: i64 = 0;
        let mut s1: i64 = 0;
        let mut s2: i64 = 0;
        let mut s3: i64 = 0;
        let mut k = 0;
        while k + 4 <= N {
            s0 += (x[k] as i64) * (w[k] as i64);
            s1 += (x[k + 1] as i64) * (w[k + 1] as i64);
            s2 += (x[k + 2] as i64) * (w[k + 2] as i64);
            s3 += (x[k + 3] as i64) * (w[k + 3] as i64);
            k += 4;
        }
        let mut sum = s0 + s1 + s2 + s3;
        while k < N {
            sum += (x[k] as i64) * (w[k] as i64);
            k += 1;
        }
        ((sum >> 12) as i32).clamp(-2047, 2047)
    }

    #[inline(always)]
    fn run_worker_1a(&self, task: &MtTaskInput, out: &mut Out1A) {
        let bpos = task.bpos;
        let ctx_byte = task.ctx_byte;
        let mcxt = task.mcxt;

        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let p0 = self.sm0.p(self.c0[i0]);
        let l0 = self.tables.stretch[p0 as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let p1 = self.sm1.p(self.c1[i1]);
        let l1 = self.tables.stretch[p1 as usize];

        let k1 = hash_u32((self.b1 as u32) ^ 0x1122_3344);
        let k2 = hash_u32((((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x2233_4455);
        let k3 = hash_u32((((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x3344_5566);
        let k4 = hash_u32(((self.b4 as u32) << 24) | ((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32));
        let k5 = mix_hash(k4, (self.b5 as u32) ^ 0x5555_1111);
        let k6 = mix_hash(k5, (self.b6 as u32) ^ 0x6666_2222);
        let k8 = mix_hash(k6, (((self.b8 as u32) << 8) | (self.b7 as u32)) ^ 0x8888_4444);
        let ppm_keys = [k8, k6, k5, k4, k3, k2, k1];
        if bpos == 7 {
            self.ppm.prefetch(ppm_keys);
        }
        let (p_ppm, ppm_conf) = self.ppm.predict(ppm_keys, bpos, ctx_byte);
        let l_ppm = (self.tables.stretch[p_ppm as usize] * ppm_conf) >> 10;

        let mut x1a = [0i32; W1A_INPUTS];
        x1a[0] = l0;
        x1a[1] = l1;
        let m1a_idx = [0, 1, 2, 3, 4, 7, 8, 9, 10];
        for (k, &m) in m1a_idx.iter().enumerate() {
            x1a[2 + k * 2] = task.hm_l[m];
            x1a[2 + k * 2 + 1] = task.hm_r[m];
        }
        x1a[20] = if (self.b1 ^ self.b3) == 0 { 400 } else { -100 };
        x1a[21] = if (self.b1 ^ self.b5) == 0 { 350 } else { -100 };
        x1a[22] = task.hm_l[5];
        x1a[23] = task.hm_l[6];
        x1a[24] = l_ppm;
        x1a[25] = ppm_conf;

        out.l0 = l0;
        out.l1 = l1;
        out.l_ppm = l_ppm;
        out.ppm_conf = ppm_conf;
        out.l1a = Self::dot_mix(&x1a, &self.w1a[mcxt]);
        out.x1a = x1a;
    }

    #[inline(always)]
    fn run_worker_1b(&self, task: &MtTaskInput, out: &mut Out1B) {
        let bpos = task.bpos;
        let ctx_byte = task.ctx_byte;
        let mcxt = task.mcxt;

        let allow_jbase = self.q_mode != 1 && self.q_mode != 4 && self.interwiki_meta == 0;
        let (p_stmp, stmp_conf) = if allow_jbase && self.cur_word_len >= 2 {
            self.jbase_idx.predict_next_bit(&self.cur_word_buf[..self.cur_word_len], bpos, ctx_byte)
        } else {
            (2048, 0)
        };
        let l_stmp = (self.tables.stretch[p_stmp as usize] * stmp_conf) >> 10;

        let (p_trie, trie_conf) = if self.q_mode == 1 || self.q_mode == 2 {
            self.trie_struct.predict(self.trie_cursor, bpos, ctx_byte)
        } else if self.q_mode == 4 || self.interwiki_meta != 0 {
            self.trie_meta.predict(self.trie_cursor, bpos, ctx_byte)
        } else {
            self.trie_prose.predict(self.trie_cursor, bpos, ctx_byte)
        };
        let l_trie = (self.tables.stretch[p_trie as usize] * trie_conf) >> 10;
        let l_trie_prose = if !self.cur_is_struct { l_trie } else { 0 };

        let mut x1b = [0i32; W1B_INPUTS];
        for (k, m) in (11..18).enumerate() {
            x1b[k * 2] = task.hm_l[m];
            x1b[k * 2 + 1] = task.hm_r[m];
        }
        x1b[14] = l_stmp;
        x1b[15] = stmp_conf;
        x1b[16] = l_trie_prose;
        x1b[17] = if !self.cur_is_struct { trie_conf } else { 0 };
        x1b[18] = if self.dipole_type == 1 { 500 } else if self.dipole_type == 2 { -500 } else { 0 };
        x1b[19] = match self.cur_sac_tier {
            0 => 500,
            1 => 150,
            _ => -300,
        };
        x1b[20] = if self.sent_start != 0 { 600 } else { -150 };
        x1b[21] = if self.word_starts_upper != 0 { 550 } else { -150 };

        out.l_stmp = l_stmp;
        out.l_trie = l_trie;
        out.trie_conf = trie_conf;
        out.l1b = Self::dot_mix(&x1b, &self.w1b[mcxt]);
        out.x1b = x1b;
    }

    #[inline(always)]
    fn run_worker_1c(&self, task: &MtTaskInput, out: &mut Out1C, l_trie_struct: i32, trie_conf_struct: i32) {
        let bpos = task.bpos;
        let ctx_byte = task.ctx_byte;
        let mcxt = task.mcxt;

        let (p_hpara, hpara_conf) = self.hpara_shard.predict(self.hpara_key, bpos, ctx_byte);
        let l_hpara = (self.tables.stretch[p_hpara as usize] * hpara_conf) >> 10;

        let l_icm1 = self.tables.stretch[self.icm1.predict() as usize];
        let l_icm2 = self.tables.stretch[self.icm2.predict() as usize];
        let l_icm_o4 = self.tables.stretch[self.icm_o4.predict() as usize];
        let l_icm_o6 = self.tables.stretch[self.icm_o6.predict() as usize];
        let l_icm_wbi = self.tables.stretch[self.icm_wbi.predict() as usize];
        let l_dmc = self.tables.stretch[self.dmc.predict() as usize];

        let mut x1c = [0i32; W1C_INPUTS];
        x1c[0] = task.hm_l[18];
        x1c[1] = task.hm_r[18];
        x1c[2] = task.hm_l[19];
        x1c[3] = task.hm_r[19];
        x1c[4] = l_icm1;
        x1c[5] = l_icm2;
        x1c[6] = l_icm_o4;
        x1c[7] = l_icm_o6;
        x1c[8] = l_icm_wbi;
        x1c[9] = l_dmc;
        x1c[10] = l_trie_struct;
        x1c[11] = trie_conf_struct;
        x1c[12] = if self.q_mode != 0 { 600 } else { -300 };
        x1c[13] = task.hm_l[11];
        x1c[14] = task.hm_l[17];
        x1c[15] = if self.interwiki_meta != 0 { 700 } else { -200 };
        x1c[16] = l_hpara;
        x1c[17] = hpara_conf;

        out.l_icm_o6 = l_icm_o6;
        out.l_dmc = l_dmc;
        out.l_hpara = l_hpara;
        out.l1c = Self::dot_mix(&x1c, &self.w1c[mcxt]);
        out.x1c = x1c;
    }

    #[inline(always)]
    fn predict_mt(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
        mt: &MtShared,
        seq: u64,
    ) -> (
        i32,
        usize,
        [i32; W1A_INPUTS],
        [i32; W1B_INPUTS],
        [i32; W1C_INPUTS],
        [i32; W1D_INPUTS],
        [i32; L2_INPUTS],
        [i32; 4],
        [i32; 8],
        [usize; 8],
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
    ) {
        self.prepare_bit(bpos, ctx_byte);
        let node = Self::local_node(bpos, ctx_byte);

        let mut hm_l = [0i32; NUM_HASH_MODELS];
        let mut hm_r = [0i32; NUM_HASH_MODELS];
        {
            let pool = if self.cur_is_struct { &self.pool_struct } else { &self.pool_prose };
            for m in 0..NUM_HASH_MODELS {
                let st = pool.slot(self.cur_slots[m]).states[node];
                let p = self.state_maps[m].p(st);
                hm_l[m] = self.tables.stretch[p as usize];

                let bslot = pool.slot(self.base_slots[m]);
                if bslot.run_len > 0 {
                    let rbit = (bslot.run_byte >> bpos) & 1;
                    let conf = ((bslot.run_len.min(16) as i32) * 90).min(1500);
                    hm_r[m] = if rbit != 0 { conf } else { -conf };
                }
            }
        }

        let mcxt = self.mixer_context(bpos);
        unsafe {
            let t = &mut *mt.task.0.get();
            t.bpos = bpos;
            t.ctx_byte = ctx_byte;
            t.mcxt = mcxt;
            t.hm_l = hm_l;
            t.hm_r = hm_r;
        }
        // Release barrier: dispatch Workers 1A, 1B, 1C in parallel
        mt.req_seq.0.store(seq, Ordering::Release);

        // Main thread runs Worker 1D (4-Cursor MatchModel) concurrently
        let eval_cursor = |mpos: usize, mlen: usize, h: &[u8]| -> (i32, i32) {
            if mlen > 0 && mpos < h.len() {
                let mbit = (h[mpos] >> bpos) & 1;
                let base_conf = match mlen {
                    1..=3 => 620,
                    4..=5 => 1050,
                    6..=7 => 1350,
                    8..=15 => 1680,
                    16..=31 => 1920,
                    _ => 2040,
                };
                let dist = h.len().saturating_sub(mpos);
                let decayed = if dist < 4_096 {
                    base_conf
                } else if dist < 65_536 {
                    (base_conf * 7) >> 3
                } else if dist < 1_048_576 {
                    (base_conf * 3) >> 2
                } else {
                    (base_conf * 5) >> 3
                };
                (
                    if mbit != 0 { decayed } else { -decayed },
                    if mbit != 0 { 650 } else { -650 },
                )
            } else {
                (0, 0)
            }
        };
        let (l_match0, c_match0) = eval_cursor(self.match_pos, self.match_len, &self.history);
        let (l_match1, c_match1) = eval_cursor(self.match1_pos, self.match1_len, &self.history);
        let (l_match_cf, c_match_cf) = eval_cursor(self.match_cf_pos, self.match_cf_len, &self.history);
        let (l_match_w, c_match_w) = eval_cursor(self.match_w_pos, self.match_w_len, &self.history);

        let mut x1d = [0i32; W1D_INPUTS];
        x1d[0] = l_match0;
        x1d[1] = c_match0;
        x1d[2] = l_match1;
        x1d[3] = c_match1;
        x1d[4] = (l_match_cf * 3) >> 2;
        x1d[5] = c_match_cf >> 1;
        x1d[6] = (l_match_w * 3) >> 2;
        x1d[7] = c_match_w >> 1;
        x1d[8] = hm_l[5];
        x1d[9] = hm_r[5];
        x1d[10] = hm_l[6];
        x1d[11] = hm_r[6];
        x1d[12] = hm_l[19];
        x1d[13] = hm_r[19];
        let l1d = Self::dot_mix(&x1d, &self.w1d[mcxt]);

        // Join Workers 1A, 1B, 1C before Layer 2
        wait_seq(&mt.done_1a.0, seq);
        wait_seq(&mt.done_1b.0, seq);
        wait_seq(&mt.done_1c.0, seq);

        let (l0, _l1, l_ppm, ppm_conf, x1a, l1a) = unsafe {
            let o = &*mt.out_1a.0.get();
            (o.l0, o.l1, o.l_ppm, o.ppm_conf, o.x1a, o.l1a)
        };
        let (l_stmp, l_trie, trie_conf, x1b, l1b) = unsafe {
            let o = &*mt.out_1b.0.get();
            (o.l_stmp, o.l_trie, o.trie_conf, o.x1b, o.l1b)
        };
        let (l_icm_o6, l_dmc, l_hpara, x1c, l1c) = unsafe {
            let o = &*mt.out_1c.0.get();
            (o.l_icm_o6, o.l_dmc, o.l_hpara, o.x1c, o.l1c)
        };

        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let i1 = ((self.b1 as usize) << 8) | i0;

        // Layer 2 input vector (14 signals)
        let mut x2 = [0i32; L2_INPUTS];
        x2[0] = l1a;
        x2[1] = if self.q_mode == 0 && self.cur_sac_tier == 2 { (l1b * 5) >> 2 } else { l1b };
        x2[2] = if self.q_mode == 1 || self.q_mode == 4 { (l1c * 5) >> 2 } else { l1c };
        x2[3] = l1d;
        x2[4] = l_stmp;
        x2[5] = l_trie;
        x2[6] = l_match0;
        x2[7] = l_match_cf;
        x2[8] = l_match_w;
        x2[9] = l_dmc;
        x2[10] = l_icm_o6;
        x2[11] = l_ppm;
        x2[12] = l_hpara;
        x2[13] = l0;

        let match_tier = (mcxt >> 3) & 3;
        let q = self.q_mode as usize;
        let c_b1 = self.b1 as usize;
        let c_qmode = q * 8 + bpos;
        let c_match = (match_tier << 3) | bpos;
        let c_word = (self.word_len.min(15) as usize) * 3 + (self.dipole_type as usize);
        let c_punct = ((self.prev_punct as usize) & 31) * 8 + bpos;
        let c_col = self.line_col.min(63) as usize;
        let c_wgap = ((self.word1 ^ self.word2) & 63) as usize;
        let c_trie = (if trie_conf > 0 { 40 } else { 0 }) + c_qmode;
        let p_ctxs = [c_b1, c_qmode, c_match, c_word, c_punct, c_col, c_wgap, c_trie];

        let lp0 = Self::dot_mix(&x2, &self.w2_b1[c_b1]);
        let lp1 = Self::dot_mix(&x2, &self.w2_qmode[c_qmode]);
        let lp2 = Self::dot_mix(&x2, &self.w2_match[c_match]);
        let lp3 = Self::dot_mix(&x2, &self.w2_word[c_word]);
        let lp4 = Self::dot_mix(&x2, &self.w2_punct[c_punct]);
        let lp5 = Self::dot_mix(&x2, &self.w2_col[c_col]);
        let lp6 = Self::dot_mix(&x2, &self.w2_wgap[c_wgap]);
        let lp7 = Self::dot_mix(&x2, &self.w2_trie[c_trie]);

        let p2_probs = [
            self.tables.squash_val(lp0),
            self.tables.squash_val(lp1),
            self.tables.squash_val(lp2),
            self.tables.squash_val(lp3),
            self.tables.squash_val(lp4),
            self.tables.squash_val(lp5),
            self.tables.squash_val(lp6),
            self.tables.squash_val(lp7),
        ];

        let pr_mix = ((lp0 + lp1 + lp2 + lp3 + lp4 + lp5 + lp6 + lp7) * 3 >> 4).clamp(-2047, 2047);

        let (p_apm1, apm1_base, apm1_frac) = self.apm1.predict(i1, pr_mix);
        let local_apm2 = ((self.cur_sac_tier.min(1) as usize) << 9)
            | (match_tier << 7)
            | (bpos << 4)
            | ((self.b1 >> 4) as usize);
        let apm2_ctx = q * 4_096 + local_apm2;
        let (p_apm2, apm2_base, apm2_frac) = self.apm2.predict(apm2_ctx, pr_mix);

        let l_apm1 = self.tables.stretch[p_apm1 as usize];
        let l_apm2 = self.tables.stretch[p_apm2 as usize];
        let l_pre = ((pr_mix + 2 * l_apm1 + 2 * l_apm2) / 5).clamp(-2047, 2047);

        let sse1_ctx = (q * 2048 + (((self.b1 >> 2) as usize) << 5) + (match_tier << 3) + bpos) & 10_239;
        let (p_sse1, sse1_base, sse1_frac) = self.sse1.predict(sse1_ctx, l_pre);
        let l_s1 = ((l_pre * 3 + self.tables.stretch[p_sse1 as usize]) >> 2).clamp(-2047, 2047);

        let sse2_ctx = (((self.b1 as usize) << 6)
            | ((self.cur_sac_tier.min(3) as usize) << 4)
            | (match_tier << 2)
            | (bpos >> 1))
            & 16_383;
        let (p_sse2, sse2_base, sse2_frac) = self.sse2.predict(sse2_ctx, l_s1);
        let l_s2 = ((l_s1 * 3 + self.tables.stretch[p_sse2 as usize]) >> 2).clamp(-2047, 2047);

        let sse3_ctx = (q * 1638 + (((self.b2 >> 4) as usize) << 8) + (((self.b1 >> 4) as usize) << 4) + ((self.cur_sac_tier.min(1) as usize) << 3) + bpos) & 8_191;
        let (p_sse3, sse3_base, sse3_frac) = self.sse3.predict(sse3_ctx, l_s2);
        let l_s3 = ((l_s2 * 3 + self.tables.stretch[p_sse3 as usize]) >> 2).clamp(-2047, 2047);

        let match_len_tier: usize = match self.match_len {
            0 => 0,
            1..=3 => 1,
            4..=7 => 2,
            8..=15 => 3,
            16..=31 => 4,
            32..=63 => 5,
            64..=127 => 6,
            _ => 7,
        };
        let ppm_conf_tier: usize = match ppm_conf {
            0 => 0,
            1..=127 => 1,
            128..=255 => 2,
            256..=511 => 3,
            512..=767 => 4,
            768..=1023 => 5,
            1024..=1279 => 6,
            _ => 7,
        };
        let sse4_ctx = (((self.b1 >> 4) as usize) << 12)
            | (q << 9)
            | (match_len_tier << 6)
            | (ppm_conf_tier << 3)
            | bpos;
        let (p_sse4, sse4_base, sse4_frac) = self.sse4.predict(sse4_ctx, l_s3);
        let l_s4 = ((l_s3 * 3 + self.tables.stretch[p_sse4 as usize]) >> 2).clamp(-2047, 2047);

        // Rev v19.0 (Q1 Option A): Single 128K Post-Arbiter APM/SSE Stage (sse5)
        // Conditioned on lexical/structural boundaries: (b1 >> 2, word_len, dipole_type, prev_punct, bpos)
        let sse5_ctx = (((self.b1 >> 2) as usize) << 11)
            | ((self.word_len.min(7) as usize) << 8)
            | (((self.dipole_type as usize) & 3) << 6)
            | (((self.prev_punct as usize) & 7) << 3)
            | bpos;
        let (p_sse5, sse5_base, sse5_frac) = self.sse5.predict(sse5_ctx, l_s4);
        let l_final = ((l_s4 * 3 + self.tables.stretch[p_sse5 as usize]) >> 2).clamp(-2047, 2047);
        let p_final = self.tables.squash_val(l_final);

        let p1_probs = [
            self.tables.squash_val(l1a),
            self.tables.squash_val(l1b),
            self.tables.squash_val(l1c),
            self.tables.squash_val(l1d),
        ];

        (
            p_final,
            mcxt,
            x1a,
            x1b,
            x1c,
            x1d,
            x2,
            p1_probs,
            p2_probs,
            p_ctxs,
            apm1_base,
            apm1_frac,
            apm2_base,
            apm2_frac,
            sse1_base,
            sse1_frac,
            sse2_base,
            sse2_frac,
            sse3_base,
            sse3_frac,
            sse4_base,
            sse4_frac,
            sse5_base,
            sse5_frac,
        )
    }

    #[inline(always)]
    fn predict(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
    ) -> (
        i32,
        usize,
        [i32; W1A_INPUTS],
        [i32; W1B_INPUTS],
        [i32; W1C_INPUTS],
        [i32; W1D_INPUTS],
        [i32; L2_INPUTS],
        [i32; 4],
        [i32; 8],
        [usize; 8],
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
        usize,
        i32,
    ) {
        self.prepare_bit(bpos, ctx_byte);
        let node = Self::local_node(bpos, ctx_byte);

        let mut hm_l = [0i32; NUM_HASH_MODELS];
        let mut hm_r = [0i32; NUM_HASH_MODELS];
        {
            let pool = if self.cur_is_struct { &self.pool_struct } else { &self.pool_prose };
            for m in 0..NUM_HASH_MODELS {
                let st = pool.slot(self.cur_slots[m]).states[node];
                let p = self.state_maps[m].p(st);
                hm_l[m] = self.tables.stretch[p as usize];

                let bslot = pool.slot(self.base_slots[m]);
                if bslot.run_len > 0 {
                    let rbit = (bslot.run_byte >> bpos) & 1;
                    let conf = ((bslot.run_len.min(16) as i32) * 90).min(1500);
                    hm_r[m] = if rbit != 0 { conf } else { -conf };
                }
            }
        }

        // Globally shared Order-0 & Order-1 (Soft Q[x] core)
        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let p0 = self.sm0.p(self.c0[i0]);
        let l0 = self.tables.stretch[p0 as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let p1 = self.sm1.p(self.c1[i1]);
        let l1 = self.tables.stretch[p1 as usize];

        // Q2: Dynamic-Order Byte PPM-D (O8 -> O6 -> O5 -> O4 -> O3 -> O2 -> O1 w/ exclusion)
        let k1 = hash_u32((self.b1 as u32) ^ 0x1122_3344);
        let k2 = hash_u32((((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x2233_4455);
        let k3 = hash_u32((((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x3344_5566);
        let k4 = hash_u32(((self.b4 as u32) << 24) | ((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32));
        let k5 = mix_hash(k4, (self.b5 as u32) ^ 0x5555_1111);
        let k6 = mix_hash(k5, (self.b6 as u32) ^ 0x6666_2222);
        let k8 = mix_hash(k6, (((self.b8 as u32) << 8) | (self.b7 as u32)) ^ 0x8888_4444);
        let ppm_keys = [k8, k6, k5, k4, k3, k2, k1];
        if bpos == 7 {
            self.ppm.prefetch(ppm_keys);
        }
        let (p_ppm, ppm_conf) = self.ppm.predict(ppm_keys, bpos, ctx_byte);
        let l_ppm = (self.tables.stretch[p_ppm as usize] * ppm_conf) >> 10;

        // Worker 1A: Somatic Core, Harmonic DCC & Byte PPM
        let mut x1a = [0i32; W1A_INPUTS];
        x1a[0] = l0;
        x1a[1] = l1;
        let m1a_idx = [0, 1, 2, 3, 4, 7, 8, 9, 10];
        for (k, &m) in m1a_idx.iter().enumerate() {
            x1a[2 + k * 2] = hm_l[m];
            x1a[2 + k * 2 + 1] = hm_r[m];
        }
        x1a[20] = if (self.b1 ^ self.b3) == 0 { 400 } else { -100 };
        x1a[21] = if (self.b1 ^ self.b5) == 0 { 350 } else { -100 };
        x1a[22] = hm_l[5];
        x1a[23] = hm_l[6];
        x1a[24] = l_ppm;
        x1a[25] = ppm_conf;

        // Active Stage 2 STMP Wake-Chain (clamped off in XML_TAG, NUMERIC_RUN, INTERWIKI_META)
        let allow_jbase = self.q_mode != 1 && self.q_mode != 4 && self.interwiki_meta == 0;
        let (p_stmp, stmp_conf) = if allow_jbase && self.cur_word_len >= 2 {
            self.jbase_idx.predict_next_bit(&self.cur_word_buf[..self.cur_word_len], bpos, ctx_byte)
        } else {
            (2048, 0)
        };
        let l_stmp = (self.tables.stretch[p_stmp as usize] * stmp_conf) >> 10;

        // Causal Multi-Byte Word/Tag Prefix Continuation Trie query
        let (p_trie, trie_conf) = if self.q_mode == 1 || self.q_mode == 2 {
            self.trie_struct.predict(self.trie_cursor, bpos, ctx_byte)
        } else if self.q_mode == 4 || self.interwiki_meta != 0 {
            self.trie_meta.predict(self.trie_cursor, bpos, ctx_byte)
        } else {
            self.trie_prose.predict(self.trie_cursor, bpos, ctx_byte)
        };
        let l_trie = (self.tables.stretch[p_trie as usize] * trie_conf) >> 10;
        let l_trie_prose = if !self.cur_is_struct { l_trie } else { 0 };
        let l_trie_struct = if self.cur_is_struct { l_trie } else { 0 };

        // Q4: Causal Prefix-Only H_para (N-1) Structural Residual Predictor
        let (p_hpara, hpara_conf) = self.hpara_shard.predict(self.hpara_key, bpos, ctx_byte);
        let l_hpara = (self.tables.stretch[p_hpara as usize] * hpara_conf) >> 10;

        // Worker 1B: Lexical O1..O3, Casefold, Sparse Cap-Word, Sent-Start, J_base & Trie Prose
        let mut x1b = [0i32; W1B_INPUTS];
        for (k, m) in (11..18).enumerate() {
            x1b[k * 2] = hm_l[m];
            x1b[k * 2 + 1] = hm_r[m];
        }
        x1b[14] = l_stmp;
        x1b[15] = stmp_conf;
        x1b[16] = l_trie_prose;
        x1b[17] = if !self.cur_is_struct { trie_conf } else { 0 };
        x1b[18] = if self.dipole_type == 1 { 500 } else if self.dipole_type == 2 { -500 } else { 0 };
        x1b[19] = match self.cur_sac_tier {
            0 => 500,
            1 => 150,
            _ => -300,
        };
        x1b[20] = if self.sent_start != 0 { 600 } else { -150 };
        x1b[21] = if self.word_starts_upper != 0 { 550 } else { -150 };

        // Worker 1C: Structural Q[x], 5 ICMs, Rolling 16M DMC, Trie Structural & H_para
        let l_icm1 = self.tables.stretch[self.icm1.predict() as usize];
        let l_icm2 = self.tables.stretch[self.icm2.predict() as usize];
        let l_icm_o4 = self.tables.stretch[self.icm_o4.predict() as usize];
        let l_icm_o6 = self.tables.stretch[self.icm_o6.predict() as usize];
        let l_icm_wbi = self.tables.stretch[self.icm_wbi.predict() as usize];
        let l_dmc = self.tables.stretch[self.dmc.predict() as usize];

        let mut x1c = [0i32; W1C_INPUTS];
        x1c[0] = hm_l[18];
        x1c[1] = hm_r[18];
        x1c[2] = hm_l[19];
        x1c[3] = hm_r[19];
        x1c[4] = l_icm1;
        x1c[5] = l_icm2;
        x1c[6] = l_icm_o4;
        x1c[7] = l_icm_o6;
        x1c[8] = l_icm_wbi;
        x1c[9] = l_dmc;
        x1c[10] = l_trie_struct;
        x1c[11] = if self.cur_is_struct { trie_conf } else { 0 };
        x1c[12] = if self.q_mode != 0 { 600 } else { -300 };
        x1c[13] = hm_l[11];
        x1c[14] = hm_l[17];
        x1c[15] = if self.interwiki_meta != 0 { 700 } else { -200 };
        x1c[16] = l_hpara;
        x1c[17] = hpara_conf;

        // Q3: 4-Cursor MatchModel helper
        let eval_cursor = |mpos: usize, mlen: usize, h: &[u8]| -> (i32, i32) {
            if mlen > 0 && mpos < h.len() {
                let mbit = (h[mpos] >> bpos) & 1;
                let base_conf = match mlen {
                    1..=3 => 620,
                    4..=5 => 1050,
                    6..=7 => 1350,
                    8..=15 => 1680,
                    16..=31 => 1920,
                    _ => 2040,
                };
                let dist = h.len().saturating_sub(mpos);
                let decayed = if dist < 4_096 {
                    base_conf
                } else if dist < 65_536 {
                    (base_conf * 7) >> 3
                } else if dist < 1_048_576 {
                    (base_conf * 3) >> 2
                } else {
                    (base_conf * 5) >> 3
                };
                (
                    if mbit != 0 { decayed } else { -decayed },
                    if mbit != 0 { 650 } else { -650 },
                )
            } else {
                (0, 0)
            }
        };
        let (l_match0, c_match0) = eval_cursor(self.match_pos, self.match_len, &self.history);
        let (l_match1, c_match1) = eval_cursor(self.match1_pos, self.match1_len, &self.history);
        let (l_match_cf, c_match_cf) = eval_cursor(self.match_cf_pos, self.match_cf_len, &self.history);
        let (l_match_w, c_match_w) = eval_cursor(self.match_w_pos, self.match_w_len, &self.history);

        let mut x1d = [0i32; W1D_INPUTS];
        x1d[0] = l_match0;
        x1d[1] = c_match0;
        x1d[2] = l_match1;
        x1d[3] = c_match1;
        x1d[4] = (l_match_cf * 3) >> 2;
        x1d[5] = c_match_cf >> 1;
        x1d[6] = (l_match_w * 3) >> 2;
        x1d[7] = c_match_w >> 1;
        x1d[8] = hm_l[5];
        x1d[9] = hm_r[5];
        x1d[10] = hm_l[6];
        x1d[11] = hm_r[6];
        x1d[12] = hm_l[19];
        x1d[13] = hm_r[19];

        let mcxt = self.mixer_context(bpos);
        let l1a = Self::dot_mix(&x1a, &self.w1a[mcxt]);
        let l1b = Self::dot_mix(&x1b, &self.w1b[mcxt]);
        let l1c = Self::dot_mix(&x1c, &self.w1c[mcxt]);
        let l1d = Self::dot_mix(&x1d, &self.w1d[mcxt]);

        // Layer 2 input vector (14 signals)
        let mut x2 = [0i32; L2_INPUTS];
        x2[0] = l1a;
        x2[1] = if self.q_mode == 0 && self.cur_sac_tier == 2 { (l1b * 5) >> 2 } else { l1b };
        x2[2] = if self.q_mode == 1 || self.q_mode == 4 { (l1c * 5) >> 2 } else { l1c };
        x2[3] = l1d;
        x2[4] = l_stmp;
        x2[5] = l_trie;
        x2[6] = l_match0;
        x2[7] = l_match_cf;
        x2[8] = l_match_w;
        x2[9] = l_dmc;
        x2[10] = l_icm_o6;
        x2[11] = l_ppm;
        x2[12] = l_hpara;
        x2[13] = l0;

        // 8-Perspective Parallel Layer-2 DCC Arbiter
        let match_tier = (mcxt >> 3) & 3;
        let q = self.q_mode as usize;
        let c_b1 = self.b1 as usize;
        let c_qmode = q * 8 + bpos;
        let c_match = (match_tier << 3) | bpos;
        let c_word = (self.word_len.min(15) as usize) * 3 + (self.dipole_type as usize);
        let c_punct = ((self.prev_punct as usize) & 31) * 8 + bpos;
        let c_col = self.line_col.min(63) as usize;
        let c_wgap = ((self.word1 ^ self.word2) & 63) as usize;
        let c_trie = (if trie_conf > 0 { 40 } else { 0 }) + c_qmode;
        let p_ctxs = [c_b1, c_qmode, c_match, c_word, c_punct, c_col, c_wgap, c_trie];

        let lp0 = Self::dot_mix(&x2, &self.w2_b1[c_b1]);
        let lp1 = Self::dot_mix(&x2, &self.w2_qmode[c_qmode]);
        let lp2 = Self::dot_mix(&x2, &self.w2_match[c_match]);
        let lp3 = Self::dot_mix(&x2, &self.w2_word[c_word]);
        let lp4 = Self::dot_mix(&x2, &self.w2_punct[c_punct]);
        let lp5 = Self::dot_mix(&x2, &self.w2_col[c_col]);
        let lp6 = Self::dot_mix(&x2, &self.w2_wgap[c_wgap]);
        let lp7 = Self::dot_mix(&x2, &self.w2_trie[c_trie]);

        let p2_probs = [
            self.tables.squash_val(lp0),
            self.tables.squash_val(lp1),
            self.tables.squash_val(lp2),
            self.tables.squash_val(lp3),
            self.tables.squash_val(lp4),
            self.tables.squash_val(lp5),
            self.tables.squash_val(lp6),
            self.tables.squash_val(lp7),
        ];

        let pr_mix = ((lp0 + lp1 + lp2 + lp3 + lp4 + lp5 + lp6 + lp7) * 3 >> 4).clamp(-2047, 2047);

        // Dual APMs in stretched logit domain
        let (p_apm1, apm1_base, apm1_frac) = self.apm1.predict(i1, pr_mix);

        let local_apm2 = ((self.cur_sac_tier.min(1) as usize) << 9)
            | (match_tier << 7)
            | (bpos << 4)
            | ((self.b1 >> 4) as usize);
        let apm2_ctx = q * 4_096 + local_apm2;
        let (p_apm2, apm2_base, apm2_frac) = self.apm2.predict(apm2_ctx, pr_mix);

        let l_apm1 = self.tables.stretch[p_apm1 as usize];
        let l_apm2 = self.tables.stretch[p_apm2 as usize];
        let l_pre = ((pr_mix + 2 * l_apm1 + 2 * l_apm2) / 5).clamp(-2047, 2047);

        // Q2: 3-Stage Cascaded SSE Chain (Progressive Radial Tension Relaxation)
        let sse1_ctx = (q * 2048 + (((self.b1 >> 2) as usize) << 5) + (match_tier << 3) + bpos) & 10_239;
        let (p_sse1, sse1_base, sse1_frac) = self.sse1.predict(sse1_ctx, l_pre);
        let l_s1 = ((l_pre * 3 + self.tables.stretch[p_sse1 as usize]) >> 2).clamp(-2047, 2047);

        let sse2_ctx = (((self.b1 as usize) << 6)
            | ((self.cur_sac_tier.min(3) as usize) << 4)
            | (match_tier << 2)
            | (bpos >> 1))
            & 16_383;
        let (p_sse2, sse2_base, sse2_frac) = self.sse2.predict(sse2_ctx, l_s1);
        let l_s2 = ((l_s1 * 3 + self.tables.stretch[p_sse2 as usize]) >> 2).clamp(-2047, 2047);

        let sse3_ctx = (q * 1638 + (((self.b2 >> 4) as usize) << 8) + (((self.b1 >> 4) as usize) << 4) + ((self.cur_sac_tier.min(1) as usize) << 3) + bpos) & 8_191;
        let (p_sse3, sse3_base, sse3_frac) = self.sse3.predict(sse3_ctx, l_s2);
        let l_s3 = ((l_s2 * 3 + self.tables.stretch[p_sse3 as usize]) >> 2).clamp(-2047, 2047);

        // Rev v18.0 (Q2 Option B): Single 64K Post-Arbiter APM/SSE Stage
        // Conditioned on (b1 >> 4, q_mode, match_len_tier, ppm_conf_tier, bpos)
        let match_len_tier: usize = match self.match_len {
            0 => 0,
            1..=3 => 1,
            4..=7 => 2,
            8..=15 => 3,
            16..=31 => 4,
            32..=63 => 5,
            64..=127 => 6,
            _ => 7,
        };
        let ppm_conf_tier: usize = match ppm_conf {
            0 => 0,
            1..=127 => 1,
            128..=255 => 2,
            256..=511 => 3,
            512..=767 => 4,
            768..=1023 => 5,
            1024..=1279 => 6,
            _ => 7,
        };
        let sse4_ctx = (((self.b1 >> 4) as usize) << 12)
            | (q << 9)
            | (match_len_tier << 6)
            | (ppm_conf_tier << 3)
            | bpos;
        let (p_sse4, sse4_base, sse4_frac) = self.sse4.predict(sse4_ctx, l_s3);
        let l_s4 = ((l_s3 * 3 + self.tables.stretch[p_sse4 as usize]) >> 2).clamp(-2047, 2047);

        // Rev v19.0 (Q1 Option A): Single 128K Post-Arbiter APM/SSE Stage (sse5)
        // Conditioned on lexical/structural boundaries: (b1 >> 2, word_len, dipole_type, prev_punct, bpos)
        let sse5_ctx = (((self.b1 >> 2) as usize) << 11)
            | ((self.word_len.min(7) as usize) << 8)
            | (((self.dipole_type as usize) & 3) << 6)
            | (((self.prev_punct as usize) & 7) << 3)
            | bpos;
        let (p_sse5, sse5_base, sse5_frac) = self.sse5.predict(sse5_ctx, l_s4);
        let l_final = ((l_s4 * 3 + self.tables.stretch[p_sse5 as usize]) >> 2).clamp(-2047, 2047);
        let p_final = self.tables.squash_val(l_final);

        let p1_probs = [
            self.tables.squash_val(l1a),
            self.tables.squash_val(l1b),
            self.tables.squash_val(l1c),
            self.tables.squash_val(l1d),
        ];

        (
            p_final,
            mcxt,
            x1a,
            x1b,
            x1c,
            x1d,
            x2,
            p1_probs,
            p2_probs,
            p_ctxs,
            apm1_base,
            apm1_frac,
            apm2_base,
            apm2_frac,
            sse1_base,
            sse1_frac,
            sse2_base,
            sse2_frac,
            sse3_base,
            sse3_frac,
            sse4_base,
            sse4_frac,
            sse5_base,
            sse5_frac,
        )
    }

    #[inline(always)]
    fn update_weights<const N: usize>(w: &mut [i32; N], x: &[i32; N], err: i32, shift: i32) {
        let mut k = 0;
        while k + 4 <= N {
            w[k] = (w[k] + ((err * x[k]) >> shift)).clamp(-8192, 8192);
            w[k + 1] = (w[k + 1] + ((err * x[k + 1]) >> shift)).clamp(-8192, 8192);
            w[k + 2] = (w[k + 2] + ((err * x[k + 2]) >> shift)).clamp(-8192, 8192);
            w[k + 3] = (w[k + 3] + ((err * x[k + 3]) >> shift)).clamp(-8192, 8192);
            k += 4;
        }
        while k < N {
            w[k] = (w[k] + ((err * x[k]) >> shift)).clamp(-8192, 8192);
            k += 1;
        }
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
        bit: u8,
        mcxt: usize,
        x1a: &[i32; W1A_INPUTS],
        x1b: &[i32; W1B_INPUTS],
        x1c: &[i32; W1C_INPUTS],
        x1d: &[i32; W1D_INPUTS],
        x2: &[i32; L2_INPUTS],
        p1_probs: &[i32; 4],
        p2_probs: &[i32; 8],
        p_ctxs: &[usize; 8],
        apm1_base: usize,
        apm1_frac: i32,
        apm2_base: usize,
        apm2_frac: i32,
        sse1_base: usize,
        sse1_frac: i32,
        sse2_base: usize,
        sse2_frac: i32,
        sse3_base: usize,
        sse3_frac: i32,
        sse4_base: usize,
        sse4_frac: i32,
        sse5_base: usize,
        sse5_frac: i32,
    ) {
        let node = Self::local_node(bpos, ctx_byte);
        let is_struct = self.cur_is_struct;
        for m in 0..NUM_HASH_MODELS {
            let slot_idx = self.cur_slots[m];
            let st = if is_struct {
                self.pool_struct.slot(slot_idx).states[node]
            } else {
                self.pool_prose.slot(slot_idx).states[node]
            };
            self.state_maps[m].update(st, bit);
            let nxt = self.tables.nex[st as usize][bit as usize];
            if is_struct {
                self.pool_struct.slot_mut(slot_idx).states[node] = nxt;
            } else {
                self.pool_prose.slot_mut(slot_idx).states[node] = nxt;
            }
        }

        // Globally shared Order-0 & Order-1
        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let st0 = self.c0[i0];
        self.sm0.update(st0, bit);
        self.c0[i0] = self.tables.nex[st0 as usize][bit as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let st1 = self.c1[i1];
        self.sm1.update(st1, bit);
        self.c1[i1] = self.tables.nex[st1 as usize][bit as usize];

        // Update 5 ICMs & 2M-DMC Wake-Chain
        self.icm1.update(bit, &self.tables.nex);
        self.icm2.update(bit, &self.tables.nex);
        self.icm_o4.update(bit, &self.tables.nex);
        self.icm_o6.update(bit, &self.tables.nex);
        self.icm_wbi.update(bit, &self.tables.nex);
        self.dmc.update(bit);

        // Layer 1 worker updates
        let target = (bit as i32) << 12;
        Self::update_weights(&mut self.w1a[mcxt], x1a, target - p1_probs[0], 16);
        Self::update_weights(&mut self.w1b[mcxt], x1b, target - p1_probs[1], 16);
        Self::update_weights(&mut self.w1c[mcxt], x1c, target - p1_probs[2], 16);
        Self::update_weights(&mut self.w1d[mcxt], x1d, target - p1_probs[3], 16);

        // D4: Update all 8 Layer-2 Perspectives governed by SMGD Ambivalence
        let amb = (p1_probs[0] - p1_probs[3]).abs() + (p1_probs[1] - p1_probs[2]).abs();
        let l2_shift = match self.q_mode {
            1 | 4 => 15,
            2 | 3 => if amb > 1200 { 15 } else { 16 },
            _ => if amb > 1800 { 15 } else { 16 },
        };
        Self::update_weights(&mut self.w2_b1[p_ctxs[0]], x2, target - p2_probs[0], l2_shift);
        Self::update_weights(&mut self.w2_qmode[p_ctxs[1]], x2, target - p2_probs[1], l2_shift);
        Self::update_weights(&mut self.w2_match[p_ctxs[2]], x2, target - p2_probs[2], l2_shift);
        Self::update_weights(&mut self.w2_word[p_ctxs[3]], x2, target - p2_probs[3], l2_shift);
        Self::update_weights(&mut self.w2_punct[p_ctxs[4]], x2, target - p2_probs[4], l2_shift);
        Self::update_weights(&mut self.w2_col[p_ctxs[5]], x2, target - p2_probs[5], l2_shift);
        Self::update_weights(&mut self.w2_wgap[p_ctxs[6]], x2, target - p2_probs[6], l2_shift);
        Self::update_weights(&mut self.w2_trie[p_ctxs[7]], x2, target - p2_probs[7], l2_shift);

        // Dual APMs + 16,384-ctx Post-APM2 SSE
        self.apm1.update(apm1_base, apm1_frac, bit, 2);
        let rate2 = MODE_APM_RATES[self.q_mode as usize];
        self.apm2.update(apm2_base, apm2_frac, bit, rate2);
        self.sse1.update(sse1_base, sse1_frac, bit, (rate2 + 1).min(4));
        self.sse2.update(sse2_base, sse2_frac, bit, (rate2 + 1).min(4));
        self.sse3.update(sse3_base, sse3_frac, bit, (rate2 + 2).min(4));
        self.sse4.update(sse4_base, sse4_frac, bit, (rate2 + 2).min(4));
        self.sse5.update(sse5_base, sse5_frac, bit, (rate2 + 2).min(4));
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        {
            let pool = if self.cur_is_struct { &mut self.pool_struct } else { &mut self.pool_prose };
            for m in 0..NUM_HASH_MODELS {
                let slot = pool.slot_mut(self.base_slots[m]);
                if slot.run_len > 0 && slot.run_byte == byte {
                    slot.run_len = slot.run_len.saturating_add(1);
                } else {
                    slot.run_byte = byte;
                    slot.run_len = 1;
                }
                slot.last_byte = byte;
            }
        }

        // Q2: Causal Multi-Byte Prefix Continuation Trie update & cursor advance
        if self.q_mode == 1 || self.q_mode == 2 {
            self.trie_struct.update(self.trie_cursor, byte);
        } else if self.q_mode == 4 || self.interwiki_meta != 0 {
            self.trie_meta.update(self.trie_cursor, byte);
        } else {
            self.trie_prose.update(self.trie_cursor, byte);
        }

        // Q2: Update Dynamic-Order Byte PPM-D (O8..O1, unconditional) & H_para shard
        let pk1 = hash_u32((self.b1 as u32) ^ 0x1122_3344);
        let pk2 = hash_u32((((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x2233_4455);
        let pk3 = hash_u32((((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x3344_5566);
        let pk4 = hash_u32(((self.b4 as u32) << 24) | ((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32));
        let pk5 = mix_hash(pk4, (self.b5 as u32) ^ 0x5555_1111);
        let pk6 = mix_hash(pk5, (self.b6 as u32) ^ 0x6666_2222);
        let pk8 = mix_hash(pk6, (((self.b8 as u32) << 8) | (self.b7 as u32)) ^ 0x8888_4444);
        self.ppm.update([pk8, pk6, pk5, pk4, pk3, pk2, pk1], byte);
        self.hpara_shard.update(self.hpara_key, byte);

        if self.b1 == b'\n' && byte == b'\n' {
            self.para_hash = hash_u32(self.para_hash ^ self.word1 ^ ((self.para_len as u32) << 16));
            self.para_len = 0;
        } else {
            self.para_len = self.para_len.saturating_add(1);
        }

        self.icm1.finish_byte(self.icm1_hash, byte);
        self.icm2.finish_byte(self.icm2_hash, byte);
        self.icm_o4.finish_byte(self.icm_o4_hash, byte);
        self.icm_o6.finish_byte(self.icm_o6_hash, byte);
        self.icm_wbi.finish_byte(self.icm_wbi_hash, byte);

        let prev_b1 = self.b1;
        self.b8 = self.b7;
        self.b7 = self.b6;
        self.b6 = self.b5;
        self.b5 = self.b4;
        self.b4 = self.b3;
        self.b3 = self.b2;
        self.b2 = self.b1;
        self.b1 = byte;
        self.roll12 = self.roll12.wrapping_mul(131).wrapping_add(byte as u32);
        if (self.history.len() & 1) == 0 {
            self.roll14_sparse = self.roll14_sparse.wrapping_mul(137).wrapping_add(byte as u32);
        }

        // D3: SUDP-L Dipoles + Word Chains + Sparse Capitalized-Word & Sentence-Start State
        if byte.is_ascii_alphabetic() {
            let low = byte | 32;
            let is_upper = if byte.is_ascii_uppercase() { 1u32 } else { 0u32 };
            if self.word_len == 0 {
                self.word_starts_upper = is_upper as u8;
            }
            self.word_case_mask = (self.word_case_mask << 1) | is_upper;
            self.word0 = self.word0.wrapping_mul(37).wrapping_add(low as u32);
            self.cap_word0 = self.cap_word0.wrapping_mul(37).wrapping_add(byte as u32);
            self.word_len = self.word_len.saturating_add(1);
            if self.cur_word_len < 32 {
                self.cur_word_buf[self.cur_word_len] = low;
                self.cur_word_len += 1;
            }
            if self.cur_word_len >= 2 {
                let (id, dm, sac) =
                    self.jbase_idx.classify_word(&self.cur_word_buf[..self.cur_word_len]);
                self.cur_jbase_id = id;
                self.cur_delta_morph = dm;
                self.cur_sac_tier = sac;
            }
            self.trie_cursor = mix_hash(self.trie_cursor, low as u32);
        } else if byte == b'_' || byte == b'-' {
            self.dipole_type = 2;
            self.word0 = self.word0.wrapping_mul(37).wrapping_add(95);
            self.cap_word0 = self.cap_word0.wrapping_mul(37).wrapping_add(95);
            self.prev_punct = byte;
            self.trie_cursor = mix_hash(self.trie_cursor, 95);
        } else {
            if self.word0 != 0 {
                self.word3 = self.word2;
                self.word2 = self.word1;
                self.word1 = self.word0;
                if self.word_starts_upper != 0 || self.cur_sac_tier > 0 {
                    self.cap_word2 = self.cap_word1;
                    self.cap_word1 = self.cap_word0;
                }
                self.word0 = 0;
                self.cap_word0 = 0;
                self.word_case_mask = 0;
                self.word_starts_upper = 0;
                self.word_len = 0;
                self.sent_start = 0;
                if self.cur_jbase_id != 0 {
                    self.prev_jbase_id = self.cur_jbase_id;
                }
                self.cur_word_len = 0;
            }
            if matches!(byte, b'.' | b'!' | b'?' | b'\n') {
                self.sent_start = 1;
            }
            self.dipole_type = if byte == b' ' || byte == b'\n' || byte == b'\r' || byte == b'\t' {
                1
            } else {
                0
            };
            self.prev_punct = byte;
            self.trie_cursor = hash_u32(self.word1 ^ ((byte as u32) << 16) ^ 0x9E37_79B9);
        }

        // D1: Bounded Q[x] 5-Mode Structural Isolation + Pipe-Split Links + blank-line Reset
        if byte == b'<' {
            self.xml_in_tag = 1;
            self.xml_tag_hash = 0;
            self.trie_cursor = 0x3C3C_0001;
        } else if byte == b'>' {
            self.xml_in_tag = 0;
        } else if self.xml_in_tag != 0 {
            self.xml_tag_hash = self.xml_tag_hash.wrapping_mul(31).wrapping_add(byte as u32);
        }

        if prev_b1 == b'{' && byte == b'{' {
            self.tmpl_depth = self.tmpl_depth.saturating_add(1).min(4);
            self.trie_cursor = 0x7B7B_0002;
        } else if prev_b1 == b'}' && byte == b'}' {
            self.tmpl_depth = self.tmpl_depth.saturating_sub(1);
        }

        if prev_b1 == b'[' && byte == b'[' {
            self.link_depth = self.link_depth.saturating_add(1).min(4);
            self.interwiki_meta = 0;
            self.link_after_pipe = 0;
        } else if prev_b1 == b']' && byte == b']' {
            self.link_depth = self.link_depth.saturating_sub(1);
            if self.link_depth == 0 {
                self.interwiki_meta = 0;
                self.link_after_pipe = 0;
            }
        } else if self.link_depth > 0 && byte == b'|' && self.link_after_pipe == 0 {
            self.link_after_pipe = 1;
        } else if self.link_depth > 0 && self.link_after_pipe == 0 && (byte == b':' || !byte.is_ascii()) {
            self.interwiki_meta = 1;
        }

        // D1: Auto-reset unclosed [[ or {{ on blank-line paragraph boundaries (double-LF)
        if prev_b1 == b'\n' && byte == b'\n' {
            self.tmpl_depth = 0;
            self.link_depth = 0;
            self.link_after_pipe = 0;
            self.interwiki_meta = 0;
            self.xml_in_tag = 0;
        }

        if byte.is_ascii_digit() {
            self.in_num_run = 1;
        } else if self.in_num_run != 0
            && prev_b1.is_ascii_digit()
            && matches!(byte, b'.' | b',' | b'-' | b':' | b'%')
        {
            self.in_num_run = 1;
        } else {
            self.in_num_run = 0;
        }

        // Route [[...|display text]] back to PROSE_BASE (0)
        self.q_mode = if self.xml_in_tag != 0 {
            1
        } else if self.tmpl_depth > 0 {
            2
        } else if self.link_depth > 0 && self.link_after_pipe == 0 {
            3
        } else if self.in_num_run != 0 {
            4
        } else {
            0
        };

        if byte == b'\n' {
            self.line_col = 0;
        } else {
            self.line_col = self.line_col.saturating_add(1);
        }

        let pos = self.history.len();
        self.history.push(byte);

        // Q3: Advance all 4 MatchModel cursors independently
        if self.match_len > 0 && self.match_pos < pos && self.history[self.match_pos] == byte {
            self.match_pos += 1;
            self.match_len = self.match_len.saturating_add(1).min(255);
        } else {
            self.match_len = 0;
        }
        if self.match1_len > 0 && self.match1_pos < pos && self.history[self.match1_pos] == byte {
            self.match1_pos += 1;
            self.match1_len = self.match1_len.saturating_add(1).min(255);
        } else {
            self.match1_len = 0;
        }
        if self.match_cf_len > 0 && self.match_cf_pos < pos
            && (self.history[self.match_cf_pos] | 32) == (byte | 32)
        {
            self.match_cf_pos += 1;
            self.match_cf_len = self.match_cf_len.saturating_add(1).min(255);
        } else {
            self.match_cf_len = 0;
        }
        if self.match_w_len > 0 && self.match_w_pos < pos && self.history[self.match_w_pos] == byte {
            self.match_w_pos += 1;
            self.match_w_len = self.match_w_len.saturating_add(1).min(255);
        } else {
            self.match_w_len = 0;
        }

        // Q4: 4-way hash-chain MatchModel with Order-12, Order-8, Order-6, Order-4, Order-3 fallback
        if pos >= 12 {
            let h12 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 7],
                    self.history[pos - 6],
                    self.history[pos - 5],
                    self.history[pos - 4],
                ])) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 11],
                    self.history[pos - 10],
                    self.history[pos - 9],
                    self.history[pos - 8],
                ])),
            ) as usize
                & 0x000F_FFFF;

            let h8 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 7],
                    self.history[pos - 6],
                    self.history[pos - 5],
                    self.history[pos - 4],
                ])),
            ) as usize
                & 0x000F_FFFF;

            let h6 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ (((self.history[pos - 5] as u32) << 8) | (self.history[pos - 4] as u32)),
            ) as usize
                & 0x000F_FFFF;

            let h4 = hash_u32(u32::from_le_bytes([
                self.history[pos - 3],
                self.history[pos - 2],
                self.history[pos - 1],
                self.history[pos],
            ])) as usize
                & 0x001F_FFFF;

            let h3 = hash_u32(
                ((self.history[pos - 2] as u32) << 16)
                    | ((self.history[pos - 1] as u32) << 8)
                    | (self.history[pos] as u32),
            ) as usize
                & 0x000F_FFFF;

            let h16 = if pos >= 16 {
                hash_u32(
                    u32::from_le_bytes([self.history[pos - 3], self.history[pos - 2], self.history[pos - 1], self.history[pos]])
                        ^ hash_u32(u32::from_le_bytes([self.history[pos - 7], self.history[pos - 6], self.history[pos - 5], self.history[pos - 4]]))
                        ^ hash_u32(u32::from_le_bytes([self.history[pos - 11], self.history[pos - 10], self.history[pos - 9], self.history[pos - 8]]))
                        ^ hash_u32(u32::from_le_bytes([self.history[pos - 15], self.history[pos - 14], self.history[pos - 13], self.history[pos - 12]])),
                ) as usize & 0x000F_FFFF
            } else { 0 };
            let h24 = if pos >= 24 {
                hash_u32(
                    (h16 as u32)
                        ^ hash_u32(u32::from_le_bytes([self.history[pos - 19], self.history[pos - 18], self.history[pos - 17], self.history[pos - 16]]))
                        ^ hash_u32(u32::from_le_bytes([self.history[pos - 23], self.history[pos - 22], self.history[pos - 21], self.history[pos - 20]])),
                ) as usize & 0x0007_FFFF
            } else { 0 };

            if self.match_len == 0 {
                if pos >= 24 {
                    for &c24_u in &self.match_t24[h24] {
                        let c24 = c24_u as usize;
                        if c24 >= 23 && c24 < pos && self.history[c24 - 23..=c24] == self.history[pos - 23..=pos] {
                            self.match_pos = c24 + 1;
                            self.match_len = 24;
                            break;
                        }
                    }
                }
                if self.match_len == 0 && pos >= 16 {
                    for &c16_u in &self.match_t16[h16] {
                        let c16 = c16_u as usize;
                        if c16 >= 15 && c16 < pos && self.history[c16 - 15..=c16] == self.history[pos - 15..=pos] {
                            self.match_pos = c16 + 1;
                            self.match_len = 16;
                            break;
                        }
                    }
                }
                if self.match_len == 0 {
                    for &c12_u in &self.match_t12[h12] {
                    let c12 = c12_u as usize;
                        if c12 >= 11
                            && c12 < pos
                            && self.history[c12 - 11..=c12] == self.history[pos - 11..=pos]
                        {
                            self.match_pos = c12 + 1;
                            self.match_len = 12;
                            break;
                        }
                    }
                }
                if self.match_len == 0 {
                    for &c8_u in &self.match_t8[h8] {
                        let c8 = c8_u as usize;
                        if c8 >= 7
                            && c8 < pos
                            && self.history[c8 - 7..=c8] == self.history[pos - 7..=pos]
                        {
                            self.match_pos = c8 + 1;
                            self.match_len = 8;
                            break;
                        }
                    }
                }
                if self.match_len == 0 {
                    for &c6_u in &self.match_t6[h6] {
                        let c6 = c6_u as usize;
                        if c6 >= 5
                            && c6 < pos
                            && self.history[c6 - 5..=c6] == self.history[pos - 5..=pos]
                        {
                            self.match_pos = c6 + 1;
                            self.match_len = 6;
                            break;
                        }
                    }
                }
                if self.match_len == 0 {
                    for &c4_u in &self.match_t4[h4] {
                        let c4 = c4_u as usize;
                        if c4 >= 3
                            && c4 < pos
                            && self.history[c4 - 3..=c4] == self.history[pos - 3..=pos]
                        {
                            self.match_pos = c4 + 1;
                            self.match_len = 4;
                            break;
                        }
                    }
                }
                if self.match_len == 0 {
                    let c3 = self.match_t3[h3] as usize;
                    if c3 >= 2
                        && c3 < pos
                        && self.history[c3 - 2..=c3] == self.history[pos - 2..=pos]
                    {
                        self.match_pos = c3 + 1;
                        self.match_len = 3;
                    }
                }
            }

            // Cursor 1: Short/Medium Match (Order-4/3)
            if self.match1_len == 0 {
                for &c4_u in &self.match_t4[h4] {
                    let c4 = c4_u as usize;
                    if c4 >= 3 && c4 < pos && (c4 + 1 != self.match_pos)
                        && self.history[c4 - 3..=c4] == self.history[pos - 3..=pos]
                    {
                        self.match1_pos = c4 + 1;
                        self.match1_len = 4;
                        break;
                    }
                }
            }

            // Cursor 2: Case-Folded Order-8 Match
            let hcf = hash_u32(
                (((self.history[pos - 3] | 32) as u32) << 24)
                    | (((self.history[pos - 2] | 32) as u32) << 16)
                    | (((self.history[pos - 1] | 32) as u32) << 8)
                    | ((self.history[pos] | 32) as u32),
            ) as usize & 0x000F_FFFF;
            if self.match_cf_len == 0 {
                for &ccf_u in &self.match_cf_t8[hcf] {
                    let ccf = ccf_u as usize;
                    if ccf >= 7 && ccf < pos {
                        let mut ok = true;
                        for d in 0..8 {
                            if (self.history[ccf - d] | 32) != (self.history[pos - d] | 32) {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            self.match_cf_pos = ccf + 1;
                            self.match_cf_len = 8;
                            break;
                        }
                    }
                }
            }
            let tcf = &mut self.match_cf_t8[hcf];
            *tcf = [pos as u32, tcf[0]];

            // Cursor 3: Word-Aligned Match
            if byte == b' ' && self.word1 != 0 {
                let hw = (hash_u32(self.word1 ^ self.word2) as usize) & 0x000F_FFFF;
                if self.match_w_len == 0 {
                    for &cw_u in &self.match_word_t[hw] {
                        let cw = cw_u as usize;
                        if cw >= 4 && cw < pos && self.history[cw - 3..=cw] == self.history[pos - 3..=pos] {
                            self.match_w_pos = cw + 1;
                            self.match_w_len = 4;
                            break;
                        }
                    }
                }
                let tw = &mut self.match_word_t[hw];
                *tw = [pos as u32, tw[0]];
            }

            if pos >= 24 {
                let t24 = &mut self.match_t24[h24];
                *t24 = [pos as u32, t24[0]];
            }
            if pos >= 16 {
                let t16 = &mut self.match_t16[h16];
                *t16 = [pos as u32, t16[0]];
            }
            let t12 = &mut self.match_t12[h12];
            *t12 = [pos as u32, t12[0], t12[1], t12[2]];
            let t8 = &mut self.match_t8[h8];
            *t8 = [pos as u32, t8[0], t8[1], t8[2]];
            let t6 = &mut self.match_t6[h6];
            *t6 = [pos as u32, t6[0]];
            let t4 = &mut self.match_t4[h4];
            *t4 = [pos as u32, t4[0]];
            self.match_t3[h3] = pos as u32;
        }
    }
}

struct ArithEncoder {
    low: u32,
    high: u32,
    underflow: u32,
    out: Vec<u8>,
    bit_buf: u8,
    bit_cnt: u8,
}

impl ArithEncoder {
    fn new(cap: usize) -> Self {
        Self {
            low: 0,
            high: 0xFFFF_FFFF,
            underflow: 0,
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    #[inline(always)]
    fn put_bit(&mut self, b: u32) {
        self.bit_buf = (self.bit_buf << 1) | (b as u8 & 1);
        self.bit_cnt += 1;
        if self.bit_cnt == 8 {
            self.out.push(self.bit_buf);
            self.bit_buf = 0;
            self.bit_cnt = 0;
        }
    }

    #[inline(always)]
    fn encode_bit(&mut self, bit: u8, p: i32) {
        let rng = (self.high - self.low) as u64 + 1;
        let mut mid = self.low.wrapping_add(((rng * (p as u64)) >> 12) as u32).wrapping_sub(1);
        if mid < self.low {
            mid = self.low;
        }
        if mid >= self.high {
            mid = self.high - 1;
        }
        if bit != 0 {
            self.high = mid;
        } else {
            self.low = mid + 1;
        }
        loop {
            if (self.high ^ self.low) < 0x8000_0000 {
                let msb = self.high >> 31;
                self.put_bit(msb);
                while self.underflow > 0 {
                    self.put_bit(msb ^ 1);
                    self.underflow -= 1;
                }
                self.low <<= 1;
                self.high = (self.high << 1) | 1;
            } else if (self.low & 0x4000_0000) != 0 && (self.high & 0x4000_0000) == 0 {
                self.underflow += 1;
                self.low = (self.low << 1) & 0x7FFF_FFFF;
                self.high = (self.high << 1) | 0x8000_0001;
            } else {
                break;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.underflow += 1;
        let msb = (self.low >> 30) & 1;
        self.put_bit(msb);
        while self.underflow > 0 {
            self.put_bit(msb ^ 1);
            self.underflow -= 1;
        }
        if self.bit_cnt > 0 {
            self.out.push(self.bit_buf << (8 - self.bit_cnt));
        }
        self.out
    }
}

struct ArithDecoder<'a> {
    low: u32,
    high: u32,
    code: u32,
    data: &'a [u8],
    pos: usize,
    bit_pos: u8,
}

impl<'a> ArithDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut dec = Self {
            low: 0,
            high: 0xFFFF_FFFF,
            code: 0,
            data,
            pos: 0,
            bit_pos: 0,
        };
        for _ in 0..32 {
            dec.code = (dec.code << 1) | dec.get_bit();
        }
        dec
    }

    #[inline(always)]
    fn get_bit(&mut self) -> u32 {
        if self.pos >= self.data.len() {
            return 0;
        }
        let b = ((self.data[self.pos] >> (7 - self.bit_pos)) & 1) as u32;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.pos += 1;
        }
        b
    }

    #[inline(always)]
    fn decode_bit(&mut self, p: i32) -> u8 {
        let rng = (self.high - self.low) as u64 + 1;
        let mut mid = self.low.wrapping_add(((rng * (p as u64)) >> 12) as u32).wrapping_sub(1);
        if mid < self.low {
            mid = self.low;
        }
        if mid >= self.high {
            mid = self.high - 1;
        }
        let bit = if self.code <= mid {
            self.high = mid;
            1u8
        } else {
            self.low = mid + 1;
            0u8
        };
        loop {
            if (self.high ^ self.low) < 0x8000_0000 {
                self.low <<= 1;
                self.high = (self.high << 1) | 1;
                self.code = (self.code << 1) | self.get_bit();
            } else if (self.low & 0x4000_0000) != 0 && (self.high & 0x4000_0000) == 0 {
                self.low = (self.low << 1) & 0x7FFF_FFFF;
                self.high = (self.high << 1) | 0x8000_0001;
                self.code = ((self.code ^ 0x4000_0000) << 1) | self.get_bit();
            } else {
                break;
            }
        }
        bit
    }
}

/// Q4: 100% Bit-Exact Reversible Causal Q[x] Pre-Normalization (XML tags & entities)
const Q_MACROS: [(u8, &[u8]); 24] = [
    (0x02, b"&amp;"),
    (0x03, b"&lt;"),
    (0x04, b"&gt;"),
    (0x05, b"&quot;"),
    (0x06, b"<page>\n    <title>"),
    (0x07, b"</title>\n    <id>"),
    (0x08, b"</id>\n    <revision>"),
    (0x0B, b"<timestamp>"),
    (0x0C, b"</timestamp>\n      <contributor>"),
    (0x0E, b"<username>"),
    (0x0F, b"</username>\n        <id>"),
    (0x10, b"</contributor>"),
    (0x11, b"<text xml:space=\"preserve\">"),
    (0x12, b"</text>\n    </revision>\n  </page>"),
    (0x13, b"<comment>"),
    (0x14, b"</comment>"),
    (0x15, b"<minor />"),
    (0x16, b"[[Category:"),
    (0x17, b"#REDIRECT [["),
    (0x18, b"{{cite "),
    (0x19, b"http://"),
    (0x1A, b"https://"),
    (0x1B, b"www."),
    (0x1C, b"</revision>\n  </page>"),
];

fn q_pre_norm(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    let n = input.len();
    while i < n {
        let b = input[i];
        if b == b'&' || b == b'<' || b == b'[' || b == b'#' || b == b'{' || b == b'h' || b == b'w' {
            let mut matched = false;
            for &(code, pat) in &Q_MACROS {
                if i + pat.len() <= n && &input[i..i + pat.len()] == pat {
                    out.push(code);
                    i += pat.len();
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
        }
        // Escape any literal control byte in 0x01..=0x1F (except \t=0x09, \n=0x0A, \r=0x0D)
        if b >= 0x01 && b <= 0x1F && b != 0x09 && b != 0x0A && b != 0x0D {
            out.push(0x01);
            out.push(b);
        } else {
            out.push(b);
        }
        i += 1;
    }
    out
}

fn q_pre_denorm(norm: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(norm.len() + (norm.len() >> 3));
    let mut i = 0;
    let n = norm.len();
    while i < n {
        let b = norm[i];
        if b == 0x01 && i + 1 < n {
            out.push(norm[i + 1]);
            i += 2;
            continue;
        }
        let mut expanded = false;
        for &(code, pat) in &Q_MACROS {
            if b == code {
                out.extend_from_slice(pat);
                expanded = true;
                break;
            }
        }
        if !expanded {
            out.push(b);
        }
        i += 1;
    }
    out
}

fn spawn_mt_workers<'scope, 'env>(
    s: &'scope std::thread::Scope<'scope, 'env>,
    pred_ptr: SendPtr<Predictor>,
    mt: &'scope MtShared,
) {
    s.spawn(move || {
        let mut seq = 1u64;
        loop {
            let v = wait_seq(&mt.req_seq.0, seq);
            if v == u64::MAX { break; }
            let p = unsafe { &*pred_ptr.get() };
            let task = unsafe { &*mt.task.0.get() };
            let out = unsafe { &mut *mt.out_1a.0.get() };
            p.run_worker_1a(task, out);
            mt.done_1a.0.store(seq, Ordering::Release);
            seq += 1;
        }
    });
    s.spawn(move || {
        let mut seq = 1u64;
        loop {
            let v = wait_seq(&mt.req_seq.0, seq);
            if v == u64::MAX { break; }
            let p = unsafe { &*pred_ptr.get() };
            let task = unsafe { &*mt.task.0.get() };
            let out = unsafe { &mut *mt.out_1b.0.get() };
            p.run_worker_1b(task, out);
            mt.done_1b.0.store(seq, Ordering::Release);
            seq += 1;
        }
    });
    s.spawn(move || {
        let mut seq = 1u64;
        loop {
            let v = wait_seq(&mt.req_seq.0, seq);
            if v == u64::MAX { break; }
            let p = unsafe { &*pred_ptr.get() };
            let task = unsafe { &*mt.task.0.get() };
            let out = unsafe { &mut *mt.out_1c.0.get() };
            let (p_trie, trie_conf) = if p.q_mode == 1 || p.q_mode == 2 {
                p.trie_struct.predict(p.trie_cursor, task.bpos, task.ctx_byte)
            } else if p.q_mode == 4 || p.interwiki_meta != 0 {
                p.trie_meta.predict(p.trie_cursor, task.bpos, task.ctx_byte)
            } else {
                p.trie_prose.predict(p.trie_cursor, task.bpos, task.ctx_byte)
            };
            let l_trie = (p.tables.stretch[p_trie as usize] * trie_conf) >> 10;
            let l_trie_struct = if p.cur_is_struct { l_trie } else { 0 };
            let trie_conf_struct = if p.cur_is_struct { trie_conf } else { 0 };
            p.run_worker_1c(task, out, l_trie_struct, trie_conf_struct);
            mt.done_1c.0.store(seq, Ordering::Release);
            seq += 1;
        }
    });
}

fn encode_payload(input: &[u8]) -> Vec<u8> {
    eprintln!(
        "[v23-gate2B] Locked v22-mt Base + 128K Post-Arbiter sse5 (word_len x dipole x punct x b1 x bpos) | encoding {} B...",
        input.len()
    );
    let mut pred = Predictor::new(input.len());
    let mut enc = ArithEncoder::new(input.len() / 4 + 64);
    let mut mode_bytes = [0u64; NUM_Q_MODES];
    let mt = MtShared::new();
    let pred_ptr = SendPtr(&pred as *const Predictor);

    std::thread::scope(|s| {
        spawn_mt_workers(s, pred_ptr, &mt);
        let mut seq = 1u64;
        for (idx, &byte) in input.iter().enumerate() {
            if idx > 0 && idx % 10_000_000 == 0 {
                eprintln!("  [enc] {} / {} MB...", idx / 1_000_000, input.len() / 1_000_000);
            }
            mode_bytes[pred.q_mode as usize] += 1;
            let mut ctx_byte = 0u8;
            for bpos in (0..8).rev() {
                let bit = (byte >> bpos) & 1;
                let (
                    p_final,
                    mcxt,
                    x1a,
                    x1b,
                    x1c,
                    x1d,
                    x2,
                    p1_probs,
                    p2_probs,
                    p_ctxs,
                    a1b,
                    a1f,
                    a2b,
                    a2f,
                    s1b,
                    s1f,
                    s2b,
                    s2f,
                    s3b,
                    s3f,
                    s4b,
                    s4f,
                    s5b,
                    s5f,
                ) = pred.predict_mt(bpos, ctx_byte, &mt, seq);
                seq += 1;
                enc.encode_bit(bit, p_final);
                pred.update_bit(
                    bpos, ctx_byte, bit, mcxt, &x1a, &x1b, &x1c, &x1d, &x2, &p1_probs, &p2_probs,
                    &p_ctxs, a1b, a1f, a2b, a2f, s1b, s1f, s2b, s2f, s3b, s3f, s4b, s4f, s5b, s5f,
                );
                ctx_byte = (ctx_byte << 1) | bit;
            }
            pred.finish_byte(byte);
        }
        mt.req_seq.0.store(u64::MAX, Ordering::Release);
    });
    let out = enc.finish();
    eprintln!(
        "  [gate2B-4] Pools: Prose {:.1}% | Struct {:.1}% | Q[x] bytes: Prose={}, XML={}, Tmpl={}, Link={}, Num={}",
        pred.pool_prose.occupancy_pct(),
        pred.pool_struct.occupancy_pct(),
        mode_bytes[0], mode_bytes[1], mode_bytes[2], mode_bytes[3], mode_bytes[4]
    );
    out
}

fn decode_payload(encoded: &[u8], out_len: usize) -> Vec<u8> {
    let mut pred = Predictor::new(out_len);
    let mut dec = ArithDecoder::new(encoded);
    let mut out = Vec::with_capacity(out_len);
    let mt = MtShared::new();
    let pred_ptr = SendPtr(&pred as *const Predictor);

    std::thread::scope(|s| {
        spawn_mt_workers(s, pred_ptr, &mt);
        let mut seq = 1u64;
        for idx in 0..out_len {
            if idx > 0 && idx % 10_000_000 == 0 {
                eprintln!("  [dec] {} / {} MB...", idx / 1_000_000, out_len / 1_000_000);
            }
            let mut ctx_byte = 0u8;
            for bpos in (0..8).rev() {
                let (
                    p_final,
                    mcxt,
                    x1a,
                    x1b,
                    x1c,
                    x1d,
                    x2,
                    p1_probs,
                    p2_probs,
                    p_ctxs,
                    a1b,
                    a1f,
                    a2b,
                    a2f,
                    s1b,
                    s1f,
                    s2b,
                    s2f,
                    s3b,
                    s3f,
                    s4b,
                    s4f,
                    s5b,
                    s5f,
                ) = pred.predict_mt(bpos, ctx_byte, &mt, seq);
                seq += 1;
                let bit = dec.decode_bit(p_final);
                pred.update_bit(
                    bpos, ctx_byte, bit, mcxt, &x1a, &x1b, &x1c, &x1d, &x2, &p1_probs, &p2_probs,
                    &p_ctxs, a1b, a1f, a2b, a2f, s1b, s1f, s2b, s2f, s3b, s3f, s4b, s4f, s5b, s5f,
                );
                ctx_byte = (ctx_byte << 1) | bit;
            }
            pred.finish_byte(ctx_byte);
            out.push(ctx_byte);
        }
        mt.req_seq.0.store(u64::MAX, Ordering::Release);
    });
    out
}

fn compress_tsc(input: &[u8]) -> Vec<u8> {
    let raw_crc = crc32_ieee(input);
    let raw_len = input.len();
    let norm = q_pre_norm(input);
    let norm_len = norm.len();
    eprintln!("[v18-Q1] Q[x] Pre-Norm: {} B -> {} B ({:.2}% saved)", raw_len, norm_len, (1.0 - norm_len as f64 / raw_len.max(1) as f64) * 100.0);
    let encoded = encode_payload(&norm);

    let (flags, payload): (u8, &[u8]) = if encoded.len() + 8 < raw_len {
        (FLAG_PAQ_V23, &encoded)
    } else {
        (FLAG_STORE, input)
    };

    let mut out = Vec::with_capacity(18 + payload.len() + 12);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_le_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_le_bytes());
    out.push(TOPOLOGY_RAW_AGNOSTIC);
    out.push(flags);
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    if flags == FLAG_PAQ_V23 {
        out.extend_from_slice(&(norm_len as u32).to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(payload);
    out.extend_from_slice(MAGIC_TRAILER);
    out.extend_from_slice(&raw_crc.to_le_bytes());
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    out
}

fn decompress_tsc(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 26 {
        return Err("Archive too short".to_string());
    }
    if &data[0..4] != MAGIC_HEADER {
        return Err("Invalid CTSC magic header".to_string());
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != VERSION_V2 {
        return Err(format!("Unsupported .tsc version: 0x{:04x}", version));
    }
    let flags = data[9];
    let raw_len = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;

    let trailer_off = data.len() - 12;
    if &data[trailer_off..trailer_off + 4] != MAGIC_TRAILER {
        return Err("Invalid STDC magic trailer".to_string());
    }
    let expected_crc = u32::from_le_bytes([
        data[trailer_off + 4],
        data[trailer_off + 5],
        data[trailer_off + 6],
        data[trailer_off + 7],
    ]);
    let trailer_len = u32::from_le_bytes([
        data[trailer_off + 8],
        data[trailer_off + 9],
        data[trailer_off + 10],
        data[trailer_off + 11],
    ]) as usize;

    if trailer_len != raw_len {
        return Err("Trailer length mismatch".to_string());
    }

    let out = if flags == FLAG_STORE {
        data[14..trailer_off].to_vec()
    } else if flags == FLAG_PAQ_V23 {
        if data.len() < 34 {
            return Err("Truncated v18 payload".to_string());
        }
        let norm_len = u32::from_le_bytes([data[14], data[15], data[16], data[17]]) as usize;
        let comp_len = u32::from_le_bytes([data[18], data[19], data[20], data[21]]) as usize;
        if 22 + comp_len != trailer_off {
            return Err("Corrupt v18 payload length".to_string());
        }
        let norm_out = decode_payload(&data[22..22 + comp_len], norm_len);
        q_pre_denorm(&norm_out)
    } else {
        return Err(format!("Unsupported flags: 0x{:02x}", flags));
    };

    if out.len() != raw_len {
        return Err("Decompressed size mismatch".to_string());
    }
    if crc32_ieee(&out) != expected_crc {
        return Err("CRC32 verification failed".to_string());
    }
    Ok(out)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: tsc_hutter <c|d|v> <input> [output]");
        process::exit(1);
    }

    let mode = args[1].as_str();
    let in_path = &args[2];
    let raw = fs::read(in_path).unwrap_or_else(|e| {
        eprintln!("Failed to read {}: {}", in_path, e);
        process::exit(1);
    });

    match mode {
        "c" => {
            let out_path = if args.len() >= 4 {
                args[3].clone()
            } else {
                format!("{}.tsc", in_path)
            };
            let t0 = Instant::now();
            let comp = compress_tsc(&raw);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&out_path, &comp).unwrap();
            let bpc = (comp.len() as f64 * 8.0) / (raw.len().max(1) as f64);
            let ratio = (raw.len() as f64) / (comp.len().max(1) as f64);
            println!(
                "COMPRESSED: {} B -> {} B ({:.2}x, {:.3} bpc) in {:.2} ms -> {}",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                dt,
                out_path
            );
        }
        "d" => {
            let out_path = if args.len() >= 4 {
                args[3].clone()
            } else {
                format!("{}.decoded", in_path)
            };
            let t0 = Instant::now();
            let dec = decompress_tsc(&raw).unwrap_or_else(|e| {
                eprintln!("Decompress error: {}", e);
                process::exit(1);
            });
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&out_path, &dec).unwrap();
            println!("DECOMPRESSED: {} B -> {} B in {:.2} ms -> {}", raw.len(), dec.len(), dt, out_path);
        }
        "v" => {
            let t0 = Instant::now();
            let comp = compress_tsc(&raw);
            let t_enc = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let dec = decompress_tsc(&comp).unwrap_or_else(|e| {
                eprintln!("Verify decompress error: {}", e);
                process::exit(1);
            });
            let t_dec = t1.elapsed().as_secs_f64() * 1000.0;

            if dec != raw {
                eprintln!("BIT-EXACT VERIFICATION FAILED!");
                process::exit(1);
            }
            let bpc = (comp.len() as f64 * 8.0) / (raw.len().max(1) as f64);
            let ratio = (raw.len() as f64) / (comp.len().max(1) as f64);
            println!(
                "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x, {:.3} bpc) | enc {:.2} ms, dec {:.2} ms",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                t_enc,
                t_dec
            );
        }
        _ => {
            eprintln!("Unknown mode '{}'. Use c, d, or v.", mode);
            process::exit(1);
        }
    }
}
