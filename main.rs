use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;
use std::time::Instant;

const MAGIC_HEADER: &[u8; 4] = b"CTSC";
const MAGIC_TRAILER: &[u8; 4] = b"STDC";
const VERSION_V2: u16 = 0x0200;
const J_SELF_DIM: u16 = 64;
const TOPOLOGY_RAW_AGNOSTIC: u8 = 4;
const FLAG_STORE: u8 = 0x00;
const FLAG_PAQ_V16: u8 = 0x10;

const NUM_Q_MODES: usize = 5;
const NUM_HASH_MODELS: usize = 10; // Q4: Pruned to 10 strictly orthogonal models for <85% pool & <300s
const NUM_MIXER_CONTEXTS: usize = NUM_Q_MODES * 256;

// Layer 1 Worker input counts (Pure-DCC Raw UTF-8 + Dynamic PPM-D/CTW + Skip-Gram Cascade v16)
const W1A_INPUTS: usize = 20; // Order0, Order1 + 4 byte models (8) + byte-gap (2) + h12/ulri3 (4) + O8-PPM (2) + CTW (2)
const W1B_INPUTS: usize = 22; // 3 lexical/J_base models (6) + icm_wbi/icm2 (2) + STMP (2) + Trie (2) + SAC/dipole (2) + sent_start/cap (2) + H_para (2) + SkipGram (2) + CTW (2)
const W1C_INPUTS: usize = 16; // structural Q[x] (2) + 5 ICMs (5) + 32M-DMC (1) + Trie Struct/Meta (2) + q_mode (1) + hw0/hjbase (2) + interwiki (1) + CTW (2)
const W1D_INPUTS: usize = 10; // 4-Cursor MatchModel w/ stem/suffix (8) + h12 (2)
const L2_INPUTS: usize = 22;  // 16 linear (incl. CTW & SkipGram) + 6 Q2 bilinear/skip-gram cross-products

// Q3: 1 GiB Prose Pool + Isolated 128 MiB Structural Pool (32B Atomic Byte-Tree Slots, 4-way = 128B/bucket)
const PROSE_BUCKETS: usize = 1 << 23;  // 1 GiB (8,388,608 buckets * 4 * 32B)
const STRUCT_BUCKETS: usize = 1 << 20; // 128 MiB (1,048,576 buckets * 4 * 32B)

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
        ((self.t[state as usize] >> 20) as i32).clamp(1, 4095)
    }

    #[inline(always)]
    fn update(&mut self, state: u8, bit: u8) {
        let v = self.t[state as usize];
        let mut cnt = (v & 1023) as i32;
        let p = (v >> 10) as i32;
        let target = (bit as i32) << 22;
        let delta = (target - p) / (cnt + 3);
        let new_p = (p + delta).clamp(1, (1 << 22) - 1) as u32;
        if cnt < 1020 {
            cnt += 1;
        }
        self.t[state as usize] = (new_p << 10) | (cnt as u32);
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
    // Q3: Cognopoptosis L2 3-hit admission filter (16M x 2 bits = 4 MiB)
    l2_filter: Vec<u8>,
}

impl ContextPool {
    fn new(num_buckets: usize) -> Self {
        Self {
            buckets: vec![Bucket::default(); num_buckets],
            mask: num_buckets - 1,
            l2_filter: vec![0u8; 1 << 22], // 4 MiB -> 16,777,216 2-bit counters
        }
    }

    #[inline(always)]
    fn lookup_or_alloc(&mut self, h: u32, require_3_hits: bool) -> usize {
        let b_idx = (h as usize) & self.mask;
        let chk = h ^ 0xA5A5_5A5A;
        let bucket = &self.buckets[b_idx];
        let mut best_k = 0usize;
        let mut best_score = u16::MAX;

        for k in 0..4 {
            let s = &bucket.slots[k];
            if s.chk == chk {
                return (b_idx << 2) | k;
            }
            if s.chk == 0 && s.states[0] == 0 {
                best_k = k;
                best_score = 0;
                break;
            }
            // Q3: LFU / age-decay score without permanent pinning (zero Metric Hysteresis)
            let score = (s.run_len as u16) * 2 + (s.states[0] as u16);
            if score < best_score {
                best_score = score;
                best_k = k;
            }
        }

        // Q3: Enforce 3-hit L2 admission on high-order hashes (drops 1- & 2-hit noise before slot alloc)
        if require_3_hits || best_score > 0 {
            let f_idx = ((h as usize) >> 2) & ((1 << 22) - 1);
            let shift = ((h as usize) & 3) * 2;
            let cnt = (self.l2_filter[f_idx] >> shift) & 3;
            let needed = if require_3_hits { 2 } else { 1 };
            if cnt < needed {
                let next_cnt = (cnt + 1).min(3);
                self.l2_filter[f_idx] = (self.l2_filter[f_idx] & !(3 << shift)) | (next_cnt << shift);
                return 0;
            }
        }

        self.buckets[b_idx].slots[best_k] = Slot {
            chk,
            run_byte: 0,
            run_len: 0,
            last_byte: 0,
            _pad: 0,
            states: [0; 24],
        };
        (b_idx << 2) | best_k
    }

    // Q3: Periodic Stage 10 Cognopoptosis age-decay so stale high-run slots yield cleanly
    fn decay_slots(&mut self) {
        for b in &mut self.buckets {
            for s in &mut b.slots {
                if s.run_len > 1 {
                    s.run_len >>= 1;
                }
            }
        }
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

/// Q2-C: Rolling 32M-State DMC Wake-Chain with Stage 10 Cognopoptosis Saturation Reset
const DMC_MAX_STATES: usize = 33_554_432;
const DMC_CLONE_THRESH: u16 = 5;
const DMC_SAT_BUDGET_BITS: u32 = 8_000_000;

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

/// Q2-A: Order-8/6/5/4/3/2/1 Byte-Aligned PPM with Exclusion & Escape Counts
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
        // Order-8 -> Order-6 -> Order-5 -> Order-4 -> Order-3 -> Order-2 -> Order-1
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


/// Q2: Dynamic Voronoi Expansion (DVE) PPM-D / Context Tree Weighting (CTW) Trie
/// Allocates nodes only where active contexts exist (up to 2M nodes = 32 MiB)
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct CtwNode {
    parent: u32,
    sym: u8,
    esc: u8,
    c0: u8,
    c1: u8,
    best_b: u8,
    best_c: u8,
    sec_b: u8,
    sec_c: u8,
    hash_next: u32,
}

const CTW_MAX_NODES: usize = 1 << 21; // 2,097,152 nodes * 16B = 32 MiB
const CTW_HT_SIZE: usize = 1 << 22;   // 4M u32 buckets = 16 MiB
const CTW_HT_MASK: usize = CTW_HT_SIZE - 1;

struct CtwTrie {
    nodes: Vec<CtwNode>,
    ht: Vec<u32>,
    num_nodes: usize,
    active_path: [u32; 7],
    active_depth: usize,
}

impl CtwTrie {
    fn new() -> Self {
        let mut nodes = vec![CtwNode::default(); CTW_MAX_NODES];
        nodes[0].c0 = 1;
        nodes[0].c1 = 1;
        Self {
            nodes,
            ht: vec![0u32; CTW_HT_SIZE],
            num_nodes: 1,
            active_path: [0; 7],
            active_depth: 1,
        }
    }

    #[inline(always)]
    fn find_child(&self, parent: u32, sym: u8) -> u32 {
        let h = (hash_u32(parent ^ ((sym as u32) << 24) ^ 0x517C_C1B7) as usize) & CTW_HT_MASK;
        let mut idx = self.ht[h];
        let mut steps = 0;
        while idx != 0 && steps < 8 {
            let n = &self.nodes[idx as usize];
            if n.parent == parent && n.sym == sym {
                return idx;
            }
            idx = n.hash_next;
            steps += 1;
        }
        0
    }

    #[inline(always)]
    fn get_or_alloc_child(&mut self, parent: u32, sym: u8) -> u32 {
        let existing = self.find_child(parent, sym);
        if existing != 0 {
            return existing;
        }
        if self.num_nodes >= CTW_MAX_NODES - 16 {
            // Stage 10 Cognopoptosis reset when DVE node pool saturates
            self.ht.fill(0);
            self.num_nodes = 1;
            self.nodes[0] = CtwNode::default();
            self.nodes[0].c0 = 1;
            self.nodes[0].c1 = 1;
        }
        let id = self.num_nodes as u32;
        self.num_nodes += 1;
        let h = (hash_u32(parent ^ ((sym as u32) << 24) ^ 0x517C_C1B7) as usize) & CTW_HT_MASK;
        let old_head = self.ht[h];
        self.nodes[id as usize] = CtwNode {
            parent,
            sym,
            esc: 1,
            c0: 1,
            c1: 1,
            best_b: 0,
            best_c: 0,
            sec_b: 0,
            sec_c: 0,
            hash_next: old_head,
        };
        self.ht[h] = id;
        id
    }

    #[inline(always)]
    fn prepare_byte(&mut self, b1: u8, b2: u8, b3: u8, b4: u8, b5: u8, b6: u8) {
        let syms = [b1, b2, b3, b4, b5, b6];
        self.active_path[0] = 0;
        let mut cur = 0u32;
        let mut depth = 1usize;
        for &s in &syms {
            let ch = self.find_child(cur, s);
            if ch == 0 {
                break;
            }
            self.active_path[depth] = ch;
            cur = ch;
            depth += 1;
        }
        self.active_depth = depth;
    }

    #[inline(always)]
    fn predict(&self, bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let shift = bpos + 1;
        let mut p_mix: i32 = 2048;
        let mut max_conf: i32 = 0;
        for d in 0..self.active_depth {
            let n = &self.nodes[self.active_path[d] as usize];
            let mut w0: i32 = 0;
            let mut w1: i32 = 0;
            let mut hits: i32 = 0;
            if n.best_c > 0 && (bpos == 7 || (n.best_b >> shift) == ctx_byte) {
                let wt = (n.best_c as i32) * 2;
                if ((n.best_b >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
                hits += n.best_c as i32;
            }
            if n.sec_c > 0 && (bpos == 7 || (n.sec_b >> shift) == ctx_byte) {
                let wt = n.sec_c as i32;
                if ((n.sec_b >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
                hits += n.sec_c as i32;
            }
            // KT bit-level fallback
            let kt0 = n.c0 as i32;
            let kt1 = n.c1 as i32;
            let p_kt = ((kt1 * 4096) / (kt0 + kt1).max(1)).clamp(32, 4064);
            let p_loc = if w0 + w1 > 0 {
                let tot = w0 + w1;
                let p_sym = ((w1 * 4096 + (tot >> 1)) / tot).clamp(32, 4064);
                let esc_den = (hits + (n.esc as i32)).max(1);
                let c_loc = ((hits.min(16) * 90 * hits) / esc_den).min(1440);
                if c_loc > max_conf { max_conf = c_loc; }
                (p_sym * 3 + p_kt) >> 2
            } else {
                p_kt
            };
            // CTW recursive weighting: blend deeper node with parent
            p_mix = if d == 0 { p_loc } else { (p_mix + p_loc * 3) >> 2 };
        }
        (p_mix.clamp(16, 4080), max_conf)
    }

    #[inline(always)]
    fn update_byte(&mut self, b1: u8, b2: u8, b3: u8, b4: u8, b5: u8, b6: u8, byte: u8) {
        let syms = [b1, b2, b3, b4, b5, b6];
        let mut cur = 0u32;
        // Update root + up to 6 dynamic levels (only allocating next level when parent has >= 2 hits)
        for d in 0..=6 {
            let n = &mut self.nodes[cur as usize];
            if n.best_b == byte {
                if n.best_c < 250 { n.best_c += 1; } else { n.best_c >>= 1; n.sec_c = (n.sec_c >> 1).max(1); }
            } else if n.sec_b == byte {
                if n.sec_c < 250 { n.sec_c += 1; }
                if n.sec_c > n.best_c {
                    core::mem::swap(&mut n.best_b, &mut n.sec_b);
                    core::mem::swap(&mut n.best_c, &mut n.sec_c);
                }
            } else {
                if n.esc < 250 { n.esc += 1; }
                if n.sec_c <= 1 {
                    n.sec_b = byte;
                    n.sec_c = 1;
                } else {
                    n.sec_c -= 1;
                }
            }
            if (byte >> 7) & 1 != 0 {
                if n.c1 < 250 { n.c1 += 1; } else { n.c0 = (n.c0 >> 1).max(1); n.c1 >>= 1; }
            } else {
                if n.c0 < 250 { n.c0 += 1; } else { n.c1 = (n.c1 >> 1).max(1); n.c0 >>= 1; }
            }
            if d < 6 {
                let total_hits = (n.best_c as u16) + (n.sec_c as u16);
                let next_existing = self.find_child(cur, syms[d]);
                if next_existing != 0 {
                    cur = next_existing;
                } else if d == 0 || total_hits >= 2 {
                    cur = self.get_or_alloc_child(cur, syms[d]);
                } else {
                    break;
                }
            }
        }
    }
}

/// Q2: Causal Multi-Word N-Gram & Byte Skip-Gram Model (8 MiB)
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct SkipSlot {
    tag: u32,
    b1: u8,
    c1: u8,
    b2: u8,
    c2: u8,
}

const SKIP_SLOTS: usize = 1 << 20; // 1M slots * 8B = 8 MiB
const SKIP_MASK: usize = SKIP_SLOTS - 1;

struct SkipGramModel {
    slots: Vec<SkipSlot>,
}

impl SkipGramModel {
    fn new() -> Self {
        Self {
            slots: vec![SkipSlot::default(); SKIP_SLOTS],
        }
    }

    #[inline(always)]
    fn query(&self, key: u32, bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let s = self.slots[(key as usize) & SKIP_MASK];
        if s.tag != key || (s.c1 == 0 && s.c2 == 0) {
            return (2048, 0);
        }
        let shift = bpos + 1;
        let mut w0: i32 = 0;
        let mut w1: i32 = 0;
        let mut hits: i32 = 0;
        if s.c1 > 0 && (bpos == 7 || (s.b1 >> shift) == ctx_byte) {
            let wt = (s.c1 as i32) * 2;
            if ((s.b1 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c1 as i32;
        }
        if s.c2 > 0 && (bpos == 7 || (s.b2 >> shift) == ctx_byte) {
            let wt = s.c2 as i32;
            if ((s.b2 >> bpos) & 1) != 0 { w1 += wt; } else { w0 += wt; }
            hits += s.c2 as i32;
        }
        if w0 + w1 == 0 {
            return (2048, 0);
        }
        let tot = w0 + w1;
        let p = ((w1 * 4096 + (tot >> 1)) / tot).clamp(32, 4064);
        let conf = (hits.min(16) * 85).min(1360);
        (p, conf)
    }

    #[inline(always)]
    fn predict(&self, keys: [u32; 4], bpos: usize, ctx_byte: u8) -> (i32, i32) {
        let mut acc_p: i64 = 0;
        let mut acc_w: i64 = 0;
        for (i, &k) in keys.iter().enumerate() {
            let (p, c) = self.query(k, bpos, ctx_byte);
            if c > 0 {
                let w = (c as i64) * (4 - i as i64);
                acc_p += (p as i64) * w;
                acc_w += w;
            }
        }
        if acc_w == 0 {
            return (2048, 0);
        }
        (
            ((acc_p + (acc_w >> 1)) / acc_w).clamp(16, 4080) as i32,
            ((acc_w >> 2).min(1360)) as i32,
        )
    }

    #[inline(always)]
    fn update_slot(&mut self, key: u32, byte: u8) {
        let s = &mut self.slots[(key as usize) & SKIP_MASK];
        if s.tag != key {
            *s = SkipSlot { tag: key, b1: byte, c1: 1, b2: 0, c2: 0 };
            return;
        }
        if s.b1 == byte {
            if s.c1 < 250 { s.c1 += 1; } else { s.c1 >>= 1; s.c2 = (s.c2 >> 1).max(1); }
        } else if s.b2 == byte {
            if s.c2 < 250 { s.c2 += 1; }
            if s.c2 > s.c1 {
                core::mem::swap(&mut s.b1, &mut s.b2);
                core::mem::swap(&mut s.c1, &mut s.c2);
            }
        } else if s.c2 <= 1 {
            s.b2 = byte;
            s.c2 = 1;
        } else {
            s.c2 -= 1;
        }
    }

    #[inline(always)]
    fn update(&mut self, keys: [u32; 4], byte: u8) {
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
    ctw: CtwTrie,
    skip_gram: SkipGramModel,

    bytes_seen: usize,
    byte_high_conf_bits: u8,

    // Q3: 4-Cursor MatchModel (Cursor0=Long, Cursor1=Short, Cursor2=CaseFold, Cursor3=WordAligned)
    history: Vec<u8>,
    match_t3: Vec<u32>,
    match_t4: Vec<[u32; 2]>,
    match_t6: Vec<[u32; 2]>,
    match_t8: Vec<[u32; 4]>,
    match_t12: Vec<[u32; 4]>,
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

    // Q4: Causal Page-Centroid H_para (N-1) lightweight lexical manifold
    hpara_hash: u32,
    hpara_table: Vec<u8>,
    hpara_sm: StateMap,
    hpara_ctx: usize,

    // Dual APMs + Q2: 8-Stage / 16-Context Non-Linear Cascaded SSE Ensemble
    apm1: Apm,
    apm2: Apm,
    sse1: Apm,
    sse2: Apm,
    sse3: Apm,
    sse4: Apm,
    sse5: Apm,
    sse6: Apm,
    sse7: Apm,
    sse8: Apm,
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
            ctw: CtwTrie::new(),
            skip_gram: SkipGramModel::new(),
            bytes_seen: 0,
            byte_high_conf_bits: 0,
            history: Vec::with_capacity(expected_len.min(105_000_000)),
            match_t3: vec![0u32; 1 << 20],
            match_t4: vec![[0u32; 2]; 1 << 21],
            match_t6: vec![[0u32; 2]; 1 << 20],
            match_t8: vec![[0u32; 4]; 1 << 20],
            match_t12: vec![[0u32; 4]; 1 << 20],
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
            hpara_hash: 0x5151_5151,
            hpara_table: vec![0u8; 1 << 18], // 256 KiB causal page-centroid state table
            hpara_sm: StateMap::new(&tables.init_probs),
            hpara_ctx: 0,
            apm1: Apm::new(65_536),
            apm2: Apm::new(NUM_Q_MODES * 4_096),
            sse1: Apm::new(10_240),
            sse2: Apm::new(16_384),
            sse3: Apm::new(8_192),
            sse4: Apm::new(16_384),
            sse5: Apm::new(16_384),
            sse6: Apm::new(16_384),
            sse7: Apm::new(16_384),
            sse8: Apm::new(16_384),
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

        // 8: 3-char Micro-ULRI harmonic window
        let u1 = Self::norm_ulri(self.b1);
        let u2 = Self::norm_ulri(self.b2);
        let u3 = Self::norm_ulri(self.b3);
        let ulri3 = hash_u32(((u3 << 16) | (u2 << 8) | u1) ^ salt ^ 0xA00A_000A);

        // 9..11: Lexical O1..O2 Word Chains + Case/Cap + J_base (pruned redundant hw2/hw_cap_gap)
        let hw0 = hash_u32(self.word0 ^ salt ^ ((self.dipole_type as u32) << 24) ^ 0xC00C_000C);
        let hw1 = mix_hash(hw0, self.word1 ^ 0xD00D_000D);
        let hw_case = mix_hash(
            hash_u32(self.word0 ^ self.cap_word1 ^ 0xCEEE_AAAA),
            ((self.word_case_mask & 0xFF) << 8)
                | ((self.word_starts_upper as u32) << 6)
                | (self.word_len.min(31) as u32),
        );
        let hjbase = hash_u32(
            (((self.cur_jbase_id as u32) << 16)
                | ((self.cur_delta_morph as u32) << 8)
                | ((self.cur_sac_tier as u32) << 5)
                | (self.word_len.min(31) as u32))
                ^ salt
                ^ (self.word0 & 0xFFFF),
        );

        // 12..13: Structural Q[x] & Positional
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

        // 5 ICM hashes
        self.icm1_hash = hash_u32(((b3 << 16) | (b2 << 8) | b1) ^ 0x4242_1337);
        self.icm2_hash = mix_hash(hw0, ((self.xml_tag_hash & 0xFF) << 8) | b1);
        self.icm_o4_hash = hash_u32(((b4 << 24) | (b3 << 16) | (b2 << 8) | b1) ^ 0x7711_4499);
        self.icm_o6_hash = mix_hash(self.icm_o4_hash, ((b6 << 8) | b5) ^ salt);
        self.icm_wbi_hash = mix_hash(hash_u32(self.word1), self.word0 ^ (b1 << 24));



        let _ = h5;
        let _ = h8;
        let _ = hs1;
        let _ = hs2;
        let _ = hw_case;
        let _ = hpos;
        // Q4: 10 strictly orthogonal models (m=0..5 use 2-hit admission; m>=6 use 3-hit admission per Q3)
        self.base_hashes = [
            h2, h3, h4, h6, hw0, hw1,       // 0..5 (2-hit admission restored for medium-range recall)
            h12, ulri3, hjbase, hstruct,    // 6..9 (3-hit admission)
        ];
    }

    #[inline(always)]
    fn prepare_bit(&mut self, bpos: usize, ctx_byte: u8) {
        if bpos == 7 {
            self.byte_high_conf_bits = 0;
            self.cur_is_struct =
                self.q_mode == 1 || self.q_mode == 2 || self.q_mode == 4 || self.interwiki_meta != 0;
            self.compute_base_hashes();
            self.ctw.prepare_byte(self.b1, self.b2, self.b3, self.b4, self.b5, self.b6);
            let pool = if self.cur_is_struct {
                &mut self.pool_struct
            } else {
                &mut self.pool_prose
            };
            for m in 0..NUM_HASH_MODELS {
                // Q3: Relax 3-hit L2 admission to m >= 6 (2-hit restored for m = 2..5)
                let req3 = m >= 6;
                let slot = pool.lookup_or_alloc(self.base_hashes[m] ^ 0x1111_1111, req3);
                self.base_slots[m] = slot;
                self.cur_slots[m] = slot;
            }
        }
        self.hpara_ctx = (mix_hash(self.hpara_hash, ((self.b1 as u32) << 12) | ((bpos as u32) << 8) | (ctx_byte as u32)) as usize) & ((1 << 18) - 1);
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
        [usize; 8],
        [i32; 8],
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

        // Order-8..Order-1 Byte PPM + Dynamic CTW/PPM-D Trie + Causal Skip-Gram
        let k1 = hash_u32((self.b1 as u32) ^ 0x1122_3344);
        let k2 = hash_u32((((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x2233_4455);
        let k3 = hash_u32((((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x3344_5566);
        let k4 = hash_u32(((self.b4 as u32) << 24) | ((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32));
        let k5 = mix_hash(k4, (self.b5 as u32) ^ 0x5555_1111);
        let k6 = mix_hash(k5, (self.b6 as u32) ^ 0x6666_2222);
        let k8 = mix_hash(k6, (((self.b8 as u32) << 8) | (self.b7 as u32)) ^ 0x8888_4444);
        let (p_ppm, ppm_conf) = self.ppm.predict([k8, k6, k5, k4, k3, k2, k1], bpos, ctx_byte);
        let l_ppm = (self.tables.stretch[p_ppm as usize] * ppm_conf) >> 10;

        let (p_ctw, ctw_conf) = self.ctw.predict(bpos, ctx_byte);
        let l_ctw = (self.tables.stretch[p_ctw as usize] * ctw_conf.max(256)) >> 10;

        let sk0 = hash_u32(self.word1 ^ self.word2 ^ 0xAA01_0001);
        let sk1 = hash_u32(self.word0 ^ self.word2 ^ 0xBB02_0002);
        let sk2 = hash_u32(self.word0 ^ self.word3 ^ 0xCC03_0003);
        let sk3 = hash_u32((((self.b3 as u32) << 8) | (self.b1 as u32)) ^ 0xDD04_0004);
        let (p_skip, skip_conf) = self.skip_gram.predict([sk0, sk1, sk2, sk3], bpos, ctx_byte);
        let l_skip = (self.tables.stretch[p_skip as usize] * skip_conf) >> 10;

        // Worker 1A: Somatic Core, Byte Models (0..3), h12 (6), ulri3 (7), O8-PPM & Dynamic CTW
        let mut x1a = [0i32; W1A_INPUTS];
        x1a[0] = l0;
        x1a[1] = l1;
        for m in 0..4 {
            x1a[2 + m * 2] = hm_l[m];
            x1a[2 + m * 2 + 1] = hm_r[m];
        }
        x1a[10] = if (self.b1 ^ self.b3) == 0 { 400 } else { -100 };
        x1a[11] = if (self.b1 ^ self.b5) == 0 { 350 } else { -100 };
        x1a[12] = hm_l[6];
        x1a[13] = hm_r[6];
        x1a[14] = hm_l[7];
        x1a[15] = hm_r[7];
        x1a[16] = l_ppm;
        x1a[17] = ppm_conf;
        x1a[18] = l_ctw;
        x1a[19] = ctw_conf;

        // Active Stage 2 STMP Wake-Chain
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

        // Q5: Causal Page-Centroid H_para prediction
        self.hpara_ctx = ((self.hpara_hash as usize & 0xFF) << 8)
            | ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let l_hpara = self.tables.stretch[self.hpara_sm.p(self.hpara_table[self.hpara_ctx]) as usize];

        let l_icm1 = self.tables.stretch[self.icm1.predict() as usize];
        let l_icm2 = self.tables.stretch[self.icm2.predict() as usize];
        let l_icm_o4 = self.tables.stretch[self.icm_o4.predict() as usize];
        let l_icm_o6 = self.tables.stretch[self.icm_o6.predict() as usize];
        let l_icm_wbi = self.tables.stretch[self.icm_wbi.predict() as usize];
        let l_dmc = self.tables.stretch[self.dmc.predict() as usize];

        // Worker 1B: Lexical hw0 (4), hw1 (5), hjbase (8), ICM_wbi, STMP, Trie Prose, H_para, SkipGram & CTW
        let mut x1b = [0i32; W1B_INPUTS];
        x1b[0] = hm_l[4];
        x1b[1] = hm_r[4];
        x1b[2] = hm_l[5];
        x1b[3] = hm_r[5];
        x1b[4] = hm_l[8];
        x1b[5] = hm_r[8];
        x1b[6] = l_icm_wbi;
        x1b[7] = l_icm2;
        x1b[8] = l_stmp;
        x1b[9] = stmp_conf;
        x1b[10] = l_trie_prose;
        x1b[11] = if !self.cur_is_struct { trie_conf } else { 0 };
        x1b[12] = if self.dipole_type == 1 { 500 } else if self.dipole_type == 2 { -500 } else { 0 };
        x1b[13] = match self.cur_sac_tier {
            0 => 500,
            1 => 150,
            _ => -300,
        };
        x1b[14] = if self.sent_start != 0 { 600 } else { -150 };
        x1b[15] = if self.word_starts_upper != 0 { 550 } else { -150 };
        x1b[16] = if !self.cur_is_struct { l_hpara } else { 0 };
        x1b[17] = if !self.cur_is_struct { 400 } else { 0 };
        x1b[18] = l_skip;
        x1b[19] = skip_conf;
        x1b[20] = l_ctw;
        x1b[21] = ctw_conf;

        // Worker 1C: Structural Q[x] (hstruct=9), 5 ICMs, Rolling 32M DMC, Trie Structural & CTW
        let mut x1c = [0i32; W1C_INPUTS];
        x1c[0] = hm_l[9];
        x1c[1] = hm_r[9];
        x1c[2] = l_icm1;
        x1c[3] = l_icm2;
        x1c[4] = l_icm_o4;
        x1c[5] = l_icm_o6;
        x1c[6] = l_icm_wbi;
        x1c[7] = l_dmc;
        x1c[8] = l_trie_struct;
        x1c[9] = if self.cur_is_struct { trie_conf } else { 0 };
        x1c[10] = if self.q_mode != 0 { 600 } else { -300 };
        x1c[11] = hm_l[4];
        x1c[12] = hm_l[8];
        x1c[13] = if self.interwiki_meta != 0 { 700 } else { -200 };
        x1c[14] = l_ctw;
        x1c[15] = ctw_conf;

        // 4-Cursor MatchModel helper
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
        x1d[8] = hm_l[6];
        x1d[9] = hm_r[6];

        let mcxt = self.mixer_context(bpos);
        let l1a = Self::dot_mix(&x1a, &self.w1a[mcxt]);
        let l1b = Self::dot_mix(&x1b, &self.w1b[mcxt]);
        let l1c = Self::dot_mix(&x1c, &self.w1c[mcxt]);
        let l1d = Self::dot_mix(&x1d, &self.w1d[mcxt]);

        // Q2: Non-Linear Bilinear & Skip-Gram Cross-Products across orthogonal Layer-1 workers
        let dip_sig = if self.dipole_type == 1 { 1024 } else if self.dipole_type == 2 { -1024 } else { -256 };
        let bi_match_dip = ((l_match0 * dip_sig) >> 11).clamp(-2047, 2047);
        let bi_stmp_dmc = ((l_stmp * l_dmc) >> 11).clamp(-2047, 2047);
        let bi_1b_1c = ((l1b * l1c) >> 11).clamp(-2047, 2047);
        let bi_1a_1d = ((l1a * l1d) >> 11).clamp(-2047, 2047);
        let bi_ctw_ppm = ((l_ctw * l_ppm) >> 11).clamp(-2047, 2047);
        let bi_skip_jbase = ((l_skip * l_stmp) >> 11).clamp(-2047, 2047);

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
        x2[12] = l_ctw;
        x2[13] = l_skip;
        x2[14] = l1;
        x2[15] = l0;
        x2[16] = bi_match_dip;
        x2[17] = bi_stmp_dmc;
        x2[18] = bi_1b_1c;
        x2[19] = bi_1a_1d;
        x2[20] = bi_ctw_ppm;
        x2[21] = bi_skip_jbase;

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

        // Q2: 8-Stage / 16-Context Non-Linear Cascaded SSE Ensemble
        let sc1 = (q * 2048 + (((self.b1 >> 2) as usize) << 5) + (match_tier << 3) + bpos) & 10_239;
        let (p_s1, b1, f1) = self.sse1.predict(sc1, l_pre);
        let l_s1 = ((l_pre * 3 + self.tables.stretch[p_s1 as usize]) >> 2).clamp(-2047, 2047);

        let sc2 = (((self.b1 as usize) << 6) | ((self.cur_sac_tier.min(3) as usize) << 4) | (match_tier << 2) | (bpos >> 1)) & 16_383;
        let (p_s2, b2, f2) = self.sse2.predict(sc2, l_s1);
        let l_s2 = ((l_s1 * 3 + self.tables.stretch[p_s2 as usize]) >> 2).clamp(-2047, 2047);

        let sc3 = (q * 1638 + (((self.b2 >> 4) as usize) << 8) + (((self.b1 >> 4) as usize) << 4) + ((self.cur_sac_tier.min(1) as usize) << 3) + bpos) & 8_191;
        let (p_s3, b3, f3) = self.sse3.predict(sc3, l_s2);
        let l_s3 = ((l_s2 * 3 + self.tables.stretch[p_s3 as usize]) >> 2).clamp(-2047, 2047);

        let sc4 = (q * 3276 + (((self.word1 as usize) & 0x1F) << 7) + (((self.b1 >> 4) as usize) << 3) + bpos) & 16_383;
        let (p_s4, b4, f4) = self.sse4.predict(sc4, l_s3);
        let l_s4 = ((l_s3 * 3 + self.tables.stretch[p_s4 as usize]) >> 2).clamp(-2047, 2047);

        let sc5 = ((((self.b2 as usize) & 0x3F) << 8) | (((self.b3 as usize) & 0x1F) << 3) | bpos) & 16_383;
        let (p_s5, b5, f5) = self.sse5.predict(sc5, l_s4);
        let l_s5 = ((l_s4 * 3 + self.tables.stretch[p_s5 as usize]) >> 2).clamp(-2047, 2047);

        let sc6 = ((((self.word2 as usize) & 0x3F) << 8) | ((self.dipole_type as usize) << 6) | ((self.sent_start as usize) << 5) | (((self.line_col as usize) & 3) << 3) | bpos) & 16_383;
        let (p_s6, b6, f6) = self.sse6.predict(sc6, l_s5);
        let l_s6 = ((l_s5 * 3 + self.tables.stretch[p_s6 as usize]) >> 2).clamp(-2047, 2047);

        let sc7 = (((self.hpara_hash as usize & 0x3F) << 8) | (((ctx_byte as usize) & 0x1F) << 3) | bpos) & 16_383;
        let (p_s7, b7, f7) = self.sse7.predict(sc7, l_s6);
        let l_s7 = ((l_s6 * 3 + self.tables.stretch[p_s7 as usize]) >> 2).clamp(-2047, 2047);

        let ctw_tier = if ctw_conf >= 512 { 3 } else if ctw_conf >= 128 { 2 } else if ctw_conf > 0 { 1 } else { 0 };
        let ppm_tier = if ppm_conf >= 512 { 3 } else if ppm_conf >= 128 { 2 } else if ppm_conf > 0 { 1 } else { 0 };
        let sc8 = (q * 3200 + (ctw_tier << 10) + (ppm_tier << 8) + (((self.b1 as usize) & 0x1F) << 3) + bpos) & 16_383;
        let (p_s8, b8, f8) = self.sse8.predict(sc8, l_s7);
        let l_final = ((l_s7 * 3 + self.tables.stretch[p_s8 as usize]) >> 2).clamp(-2047, 2047);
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
            [b1, b2, b3, b4, b5, b6, b7, b8],
            [f1, f2, f3, f4, f5, f6, f7, f8],
        )
    }

    #[inline(always)]
    fn update_weights<const N: usize>(w: &mut [i32; N], x: &[i32; N], err: i32, shift: i32) {
        for k in 0..N {
            let dw = (err * x[k]) >> shift;
            w[k] = (w[k] + dw).clamp(-8192, 8192);
        }
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
        bit: u8,
        p_final: i32,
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
        sb: &[usize; 8],
        sf: &[i32; 8],
    ) {
        // Q4: Causal Bit-Update Skipping (depends strictly on decoded prefix p_final & bit)
        let high_conf_skip = (bit == 1 && p_final >= 4048) || (bit == 0 && p_final <= 48);
        if high_conf_skip {
            self.byte_high_conf_bits += 1;
        }

        let node = Self::local_node(bpos, ctx_byte);
        let is_struct = self.cur_is_struct;
        let model_limit = if high_conf_skip { 4 } else { NUM_HASH_MODELS };
        for m in 0..model_limit {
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

        if !high_conf_skip {
            self.icm1.update(bit, &self.tables.nex);
            self.icm2.update(bit, &self.tables.nex);
            self.icm_o4.update(bit, &self.tables.nex);
            self.icm_o6.update(bit, &self.tables.nex);
            self.icm_wbi.update(bit, &self.tables.nex);
            self.dmc.update(bit);
        }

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

        // Q5: Causal Page-Centroid H_para update
        let hst = self.hpara_table[self.hpara_ctx];
        self.hpara_sm.update(hst, bit);
        self.hpara_table[self.hpara_ctx] = self.tables.nex[hst as usize][bit as usize];

        // Dual APMs + 8-Stage Cascaded SSE Ensemble
        self.apm1.update(apm1_base, apm1_frac, bit, 2);
        let rate2 = MODE_APM_RATES[self.q_mode as usize];
        self.apm2.update(apm2_base, apm2_frac, bit, rate2);
        self.sse1.update(sb[0], sf[0], bit, (rate2 + 1).min(4));
        self.sse2.update(sb[1], sf[1], bit, (rate2 + 1).min(4));
        self.sse3.update(sb[2], sf[2], bit, (rate2 + 1).min(4));
        self.sse4.update(sb[3], sf[3], bit, (rate2 + 1).min(4));
        self.sse5.update(sb[4], sf[4], bit, (rate2 + 1).min(4));
        self.sse6.update(sb[5], sf[5], bit, (rate2 + 1).min(4));
        self.sse7.update(sb[6], sf[6], bit, (rate2 + 1).min(4));
        self.sse8.update(sb[7], sf[7], bit, (rate2 + 1).min(4));
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        self.bytes_seen += 1;
        if (self.bytes_seen & 0x3F_FFFF) == 0 {
            self.pool_prose.decay_slots();
            self.pool_struct.decay_slots();
        }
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

        // Q4: Causal Byte-Level Skip for redundant deep-match locked runs
        let skip_secondary = self.byte_high_conf_bits == 8 && self.match_len >= 24;
        if !skip_secondary {
            if self.q_mode == 1 || self.q_mode == 2 {
                self.trie_struct.update(self.trie_cursor, byte);
            } else if self.q_mode == 4 || self.interwiki_meta != 0 {
                self.trie_meta.update(self.trie_cursor, byte);
            } else {
                self.trie_prose.update(self.trie_cursor, byte);
            }

            let k1 = hash_u32((self.b1 as u32) ^ 0x1122_3344);
            let k2 = hash_u32((((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x2233_4455);
            let k3 = hash_u32((((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32)) ^ 0x3344_5566);
            let k4 = hash_u32(((self.b4 as u32) << 24) | ((self.b3 as u32) << 16) | ((self.b2 as u32) << 8) | (self.b1 as u32));
            let k5 = mix_hash(k4, (self.b5 as u32) ^ 0x5555_1111);
            let k6 = mix_hash(k5, (self.b6 as u32) ^ 0x6666_2222);
            let k8 = mix_hash(k6, (((self.b8 as u32) << 8) | (self.b7 as u32)) ^ 0x8888_4444);
            self.ppm.update([k8, k6, k5, k4, k3, k2, k1], byte);
            self.ctw.update_byte(self.b1, self.b2, self.b3, self.b4, self.b5, self.b6, byte);

            let sk0 = hash_u32(self.word1 ^ self.word2 ^ 0xAA01_0001);
            let sk1 = hash_u32(self.word0 ^ self.word2 ^ 0xBB02_0002);
            let sk2 = hash_u32(self.word0 ^ self.word3 ^ 0xCC03_0003);
            let sk3 = hash_u32((((self.b3 as u32) << 8) | (self.b1 as u32)) ^ 0xDD04_0004);
            self.skip_gram.update([sk0, sk1, sk2, sk3], byte);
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

        // Q1: Pure Raw UTF-8 (all bytes processed natively)
        if byte.is_ascii_alphabetic() {
                let low = byte | 32;
                let is_upper = if byte.is_ascii_uppercase() { 1u32 } else { 0u32 };
                if self.word_len == 0 && is_upper != 0 {
                    self.word_starts_upper = 1;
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
                    if !self.cur_is_struct && self.cur_sac_tier > 0 {
                        self.hpara_hash = mix_hash(self.hpara_hash, self.word1 ^ ((self.cur_jbase_id as u32) << 16));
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

            // Guarded Q[x] 5-Mode Structural Isolation (only literal ASCII triggers XML/Tmpl/Link)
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

        if prev_b1 == b'\n' && byte == b'\n' {
            self.tmpl_depth = 0;
            self.link_depth = 0;
            self.link_after_pipe = 0;
            self.interwiki_meta = 0;
            self.xml_in_tag = 0;
            self.hpara_hash = 0x5151_5151;
        }
        if byte == b'>' && self.xml_tag_hash == 0x001D_F0A5 {
            self.hpara_hash = 0x5151_5151;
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

            // Q2-C: Cursor 3: Word-Aligned & Stem/Suffix Match
            if byte == b' ' && self.word1 != 0 {
                let hw = (hash_u32(self.word1 ^ self.word2 ^ ((self.cur_jbase_id as u32) << 16)) as usize) & 0x000F_FFFF;
                if self.match_w_len == 0 {
                    for &cw_u in &self.match_word_t[hw] {
                        let cw = cw_u as usize;
                        if cw >= 4 && cw < pos && (self.history[cw - 3..=cw] == self.history[pos - 3..=pos]
                            || ((self.history[cw - 1] | 32) == (self.history[pos - 1] | 32) && (self.history[cw] | 32) == (self.history[pos] | 32)))
                        {
                            self.match_w_pos = cw + 1;
                            self.match_w_len = 4;
                            break;
                        }
                    }
                }
                let tw = &mut self.match_word_t[hw];
                *tw = [pos as u32, tw[0]];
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

fn encode_payload(input: &[u8]) -> Vec<u8> {
    eprintln!(
        "[v16-gate2B] Raw UTF-8 + Dynamic CTW/PPM-D + 8-SSE/16-Ctx + SkipGram + 1G/128M (m>=6 3-Hit) + 10-Model Causal Skip | encoding {} B...",
        input.len()
    );
    let mut pred = Predictor::new(input.len());
    let mut enc = ArithEncoder::new(input.len() / 4 + 64);
    let mut mode_bytes = [0u64; NUM_Q_MODES];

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
                sb,
                sf,
            ) = pred.predict(bpos, ctx_byte);
            enc.encode_bit(bit, p_final);
            pred.update_bit(
                bpos, ctx_byte, bit, p_final, mcxt, &x1a, &x1b, &x1c, &x1d, &x2, &p1_probs,
                &p2_probs, &p_ctxs, a1b, a1f, a2b, a2f, &sb, &sf,
            );
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(byte);
    }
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
                sb,
                sf,
            ) = pred.predict(bpos, ctx_byte);
            let bit = dec.decode_bit(p_final);
            pred.update_bit(
                bpos, ctx_byte, bit, p_final, mcxt, &x1a, &x1b, &x1c, &x1d, &x2, &p1_probs,
                &p2_probs, &p_ctxs, a1b, a1f, a2b, a2f, &sb, &sf,
            );
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(ctx_byte);
        out.push(ctx_byte);
    }
    out
}

fn compress_tsc(input: &[u8]) -> Vec<u8> {
    let raw_crc = crc32_ieee(input);
    let raw_len = input.len();
    let encoded = encode_payload(input);

    let (flags, use_paq) = if encoded.len() + 8 < raw_len {
        (FLAG_PAQ_V16, true)
    } else {
        (FLAG_STORE, false)
    };

    let mut out = Vec::with_capacity(24 + encoded.len() + 12);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_le_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_le_bytes());
    out.push(TOPOLOGY_RAW_AGNOSTIC);
    out.push(flags);
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    if use_paq {
        out.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
        out.extend_from_slice(&encoded);
    } else {
        out.extend_from_slice(input);
    }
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
    } else if flags == FLAG_PAQ_V16 {
        if data.len() < 30 {
            return Err("Truncated v16 payload".to_string());
        }
        let comp_len = u32::from_le_bytes([data[14], data[15], data[16], data[17]]) as usize;
        if 18 + comp_len != trailer_off {
            return Err("Corrupt v16 payload length".to_string());
        }
        decode_payload(&data[18..18 + comp_len], raw_len)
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
