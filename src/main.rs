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
const FLAG_PAQ_V7: u8 = 0x07;

const NUM_Q_MODES: usize = 5;
const NUM_HASH_MODELS: usize = 20;
const NUM_MIXER_INPUTS: usize = 44; // 20*2 + Order0 + Order1 + 2*MatchModel
const NUM_MIXER_CONTEXTS: usize = NUM_Q_MODES * 256;

// 4,194,304 buckets * 4 slots * 16 bytes = 268,435,456 bytes (~256 MiB)
const BUCKET_COUNT: usize = 1 << 22;
const BUCKET_MASK: usize = BUCKET_COUNT - 1;

const MODE_SALTS: [u32; NUM_Q_MODES] = [
    0x1357_9BDF,
    0x2468_ACE0,
    0x9E37_79B9,
    0x85EB_CA6B,
    0xC2B2_AE35,
];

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

#[inline(always)]
fn fnv1a_bytes(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    if h == 0 { 1 } else { h }
}

struct JBaseIndex {
    hashes: [u32; 4096],
    ids: [u16; 4096], // 0 = empty, 1..=64 = GIST_64, 65..=1264 = J_BASE_1200
}

impl JBaseIndex {
    fn new() -> Self {
        let mut idx = Self {
            hashes: [0u32; 4096],
            ids: [0u16; 4096],
        };
        for (i, w) in GIST_64.iter().enumerate() {
            idx.insert(w, (i + 1) as u16);
        }
        for (i, w) in J_BASE_1200.iter().enumerate() {
            idx.insert(w, (i + 65) as u16);
        }
        idx
    }

    fn insert(&mut self, word: &[u8], id: u16) {
        let h = fnv1a_bytes(word);
        let mut pos = (h as usize) & 4095;
        while self.ids[pos] != 0 {
            pos = (pos + 1) & 4095;
        }
        self.hashes[pos] = h;
        self.ids[pos] = id;
    }

    #[inline(always)]
    fn lookup_exact(&self, word: &[u8]) -> u16 {
        if word.is_empty() {
            return 0;
        }
        let h = fnv1a_bytes(word);
        let mut pos = (h as usize) & 4095;
        for _ in 0..16 {
            let id = self.ids[pos];
            if id == 0 {
                return 0;
            }
            if self.hashes[pos] == h {
                let target = if id <= 64 {
                    GIST_64[(id - 1) as usize]
                } else {
                    J_BASE_1200[(id - 65) as usize]
                };
                if target == word {
                    return id;
                }
            }
            pos = (pos + 1) & 4095;
        }
        0
    }

    // Returns (jbase_id, delta_morph, sac_tier)
    #[inline(always)]
    fn classify_word(&self, word: &[u8]) -> (u16, u8, u8) {
        let exact = self.lookup_exact(word);
        if exact != 0 {
            let sac = if exact <= 64 { 0 } else { 1 };
            return (exact, 0, sac);
        }
        // Try Delta_morph suffix stripping
        for (si, suf) in SUFFIXES.iter().enumerate() {
            if word.len() > suf.len() + 2 && word.ends_with(suf) {
                let stem = &word[..word.len() - suf.len()];
                let id = self.lookup_exact(stem);
                if id != 0 {
                    let sac = if id <= 64 { 0 } else { 1 };
                    return (id, ((si + 1) as u8) << 4, sac);
                }
            }
        }
        // Try Delta_morph prefix stripping
        for (pi, pre) in PREFIXES.iter().enumerate() {
            if word.len() > pre.len() + 2 && word.starts_with(pre) {
                let stem = &word[pre.len()..];
                let id = self.lookup_exact(stem);
                if id != 0 {
                    let sac = if id <= 64 { 0 } else { 1 };
                    return (id, (pi + 1) as u8, sac);
                }
            }
        }
        // High-salience anchor (||nabla Xi|| > tau_snap)
        (0, 0, 2)
    }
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

#[derive(Clone, Copy)]
#[repr(C)]
struct Slot {
    chk: u32,
    run_byte: u8,
    run_len: u8,
    states: [u8; 7],
    last_byte: u8,
    _pad: [u8; 2],
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            chk: 0,
            run_byte: 0,
            run_len: 0,
            states: [0; 7],
            last_byte: 0,
            _pad: [0; 2],
        }
    }
}

struct ContextPool {
    slots: Vec<Slot>,
}

impl ContextPool {
    fn new() -> Self {
        Self {
            slots: vec![Slot::default(); BUCKET_COUNT * 4],
        }
    }

    #[inline(always)]
    fn lookup_or_alloc(&mut self, h: u32) -> usize {
        let b_idx = ((h as usize) & BUCKET_MASK) << 2;
        let chk = h ^ 0xA5A5_5A5A;
        let mut best_i = b_idx;
        let mut best_score = u16::MAX;

        for k in 0..4 {
            let idx = b_idx + k;
            let s = &self.slots[idx];
            if s.chk == chk {
                return idx;
            }
            if s.chk == 0 && s.states[0] == 0 {
                best_i = idx;
                best_score = 0;
                break;
            }
            let score = (s.run_len as u16) * 4 + (s.states[0] as u16);
            if score < best_score {
                best_score = score;
                best_i = idx;
            }
        }

        self.slots[best_i] = Slot {
            chk,
            run_byte: 0,
            run_len: 0,
            states: [0; 7],
            last_byte: 0,
            _pad: [0; 2],
        };
        best_i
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
    pool: ContextPool,
    state_maps: Vec<StateMap>,
    c0: Vec<u8>, // 5 * 256
    c1: Vec<u8>, // 5 * 65536
    sm0: StateMap,
    sm1: StateMap,

    // Rolling byte history & 2-way hash-chain MatchModel
    history: Vec<u8>,
    match_t4: Vec<u32>,
    match_t8: Vec<[u32; 2]>,
    match_t12: Vec<[u32; 2]>,
    match_pos: usize,
    match_len: usize,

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

    // SUDP-L Dipoles & J_base / Delta_morph / Stage 7 SAC state
    word0: u32,
    word1: u32,
    word2: u32,
    word3: u32,
    word_len: u8,
    prev_punct: u8,
    dipole_type: u8, // 0=other, 1=whitespace(32), 2=covalent_weld(95)

    cur_word_buf: [u8; 32],
    cur_word_len: usize,
    cur_jbase_id: u16,
    prev_jbase_id: u16,
    cur_delta_morph: u8,
    cur_sac_tier: u8, // 0=GIST, 1=J_BASE, 2=ANCHOR

    // Q[x] 5-Mode structural state
    q_mode: u8, // 0=PROSE_BASE, 1=XML_TAG, 2=TEMPLATE, 3=WIKILINK, 4=NUMERIC_RUN
    xml_in_tag: u8,
    xml_tag_hash: u32,
    tmpl_depth: u8,
    link_depth: u8,
    in_num_run: u8,
    line_col: u16,

    // Per-byte cached slots
    base_hashes: [u32; NUM_HASH_MODELS],
    base_slots: [usize; NUM_HASH_MODELS],
    cur_slots: [usize; NUM_HASH_MODELS],

    // 5-Mode Isolated Logistic Mixer (5 * 256 contexts)
    weights: Vec<[i32; NUM_MIXER_INPUTS]>,

    // 5-Mode Isolated Dual APMs
    apm1: Apm,
    apm2: Apm,
}

impl Predictor {
    fn new(expected_len: usize) -> Self {
        let tables = Tables::new();
        let mut state_maps = Vec::with_capacity(NUM_HASH_MODELS);
        for _ in 0..NUM_HASH_MODELS {
            state_maps.push(StateMap::new(&tables.init_probs));
        }
        let sm0 = StateMap::new(&tables.init_probs);
        let sm1 = StateMap::new(&tables.init_probs);

        Self {
            tables,
            jbase_idx: JBaseIndex::new(),
            pool: ContextPool::new(),
            state_maps,
            c0: vec![0u8; NUM_Q_MODES * 256],
            c1: vec![0u8; NUM_Q_MODES * 65_536],
            sm0,
            sm1,
            history: Vec::with_capacity(expected_len.min(105_000_000)),
            match_t4: vec![0u32; 1 << 22],
            match_t8: vec![[0u32; 2]; 1 << 21],
            match_t12: vec![[0u32; 2]; 1 << 21],
            match_pos: 0,
            match_len: 0,
            b1: 0,
            b2: 0,
            b3: 0,
            b4: 0,
            b5: 0,
            b6: 0,
            b7: 0,
            b8: 0,
            roll12: 0,
            word0: 0,
            word1: 0,
            word2: 0,
            word3: 0,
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
            in_num_run: 0,
            line_col: 0,
            base_hashes: [0; NUM_HASH_MODELS],
            base_slots: [0; NUM_HASH_MODELS],
            cur_slots: [0; NUM_HASH_MODELS],
            weights: vec![[512i32; NUM_MIXER_INPUTS]; NUM_MIXER_CONTEXTS],
            apm1: Apm::new(NUM_Q_MODES * 65_536),
            apm2: Apm::new(NUM_Q_MODES * 4_096),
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

        // 0..6: Multi-order byte contexts (strictly salted by Q[x] mode)
        let h2 = hash_u32(((b2 << 8) | b1) ^ salt ^ 0x1001_0001);
        let h3 = mix_hash(h2, b3 ^ 0x2002_0002);
        let h4 = mix_hash(h3, b4 ^ 0x3003_0003);
        let h5 = mix_hash(h4, b5 ^ 0x4004_0004);
        let h6 = mix_hash(h5, b6 ^ 0x5005_0005);
        let h8 = mix_hash(mix_hash(h6, b7), b8 ^ 0x6006_0006);
        let h12 = hash_u32(self.roll12 ^ salt ^ 0x7007_0007);

        // 7..8: Sparse skip contexts
        let hs1 = hash_u32(((b4 << 8) | b2) ^ salt ^ 0x8008_0008);
        let hs2 = hash_u32(((b3 << 8) | b1) ^ salt ^ 0x9009_0009);

        // 9..11: 3-, 4-, and 5-char Micro-ULRI harmonic windows
        let u1 = Self::norm_ulri(self.b1);
        let u2 = Self::norm_ulri(self.b2);
        let u3 = Self::norm_ulri(self.b3);
        let u4 = Self::norm_ulri(self.b4);
        let u5 = Self::norm_ulri(self.b5);
        let ulri3 = hash_u32(((u3 << 16) | (u2 << 8) | u1) ^ salt ^ 0xA00A_000A);
        let ulri4 = mix_hash(ulri3, u4 ^ 0xB00B_000B);
        let ulri5 = mix_hash(ulri4, u5 ^ 0xB11B_111B);

        // 12..15: SUDP-L Dipole-aware word chains (32 vs 95)
        let hw0 = hash_u32(self.word0 ^ salt ^ ((self.dipole_type as u32) << 24) ^ 0xC00C_000C);
        let hw1 = mix_hash(hw0, self.word1 ^ 0xD00D_000D);
        let hw2 = mix_hash(hw1, self.word2 ^ 0xE00E_000E);
        let hw_skip = mix_hash(hw0, self.word2 ^ 0xF00F_000F);

        // 16..17: O_score J_base (N_cryst <= 1200) + Delta_morph + Stage 7 SAC
        let hjbase = hash_u32(
            (((self.cur_jbase_id as u32) << 16)
                | ((self.cur_delta_morph as u32) << 8)
                | ((self.cur_sac_tier as u32) << 5)
                | (self.word_len.min(31) as u32))
                ^ salt
                ^ (self.word0 & 0xFFFF),
        );
        let hjbase_chain = hash_u32(
            (((self.prev_jbase_id as u32) << 16)
                | ((self.cur_jbase_id as u32) << 3)
                | (self.dipole_type as u32))
                ^ salt
                ^ (b1 << 20),
        );

        // 18..19: Q[x] structural & positional contexts
        let hstruct = mix_hash(
            self.xml_tag_hash ^ salt,
            ((self.tmpl_depth as u32) << 16)
                | ((self.link_depth as u32) << 12)
                | ((self.xml_in_tag as u32) << 8)
                | b1,
        );
        let hpos = hash_u32(
            (((self.line_col.min(127) as u32) << 16)
                | ((self.prev_punct as u32) << 8)
                | b1)
                ^ (b2 << 20)
                ^ salt,
        );

        self.base_hashes = [
            h2, h3, h4, h5, h6, h8, h12, hs1, hs2, ulri3, ulri4, ulri5, hw0, hw1, hw2, hw_skip,
            hjbase, hjbase_chain, hstruct, hpos,
        ];
    }

    #[inline(always)]
    fn prepare_bit(&mut self, bpos: usize, ctx_byte: u8) {
        if bpos == 7 {
            self.compute_base_hashes();
            for m in 0..NUM_HASH_MODELS {
                let slot = self.pool.lookup_or_alloc(self.base_hashes[m] ^ 0x1111_1111);
                self.base_slots[m] = slot;
                self.cur_slots[m] = slot;
            }
        } else if bpos == 4 {
            let nib = (ctx_byte >> 5) as u32;
            for m in 0..NUM_HASH_MODELS {
                let h = mix_hash(self.base_hashes[m], nib ^ 0x2222_2222);
                self.cur_slots[m] = self.pool.lookup_or_alloc(h);
            }
        } else if bpos == 1 {
            let nib = (ctx_byte >> 2) as u32;
            for m in 0..NUM_HASH_MODELS {
                let h = mix_hash(self.base_hashes[m], nib ^ 0x3333_3333);
                self.cur_slots[m] = self.pool.lookup_or_alloc(h);
            }
        }
    }

    #[inline(always)]
    fn local_node(bpos: usize, ctx_byte: u8) -> usize {
        match bpos {
            7 | 4 | 1 => 0,
            6 | 3 | 0 => 1 + ((ctx_byte & 1) as usize),
            5 | 2 => 3 + ((ctx_byte & 3) as usize),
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
    fn predict(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
    ) -> (i32, i32, usize, usize, i32, usize, i32, [i32; NUM_MIXER_INPUTS]) {
        self.prepare_bit(bpos, ctx_byte);
        let node = Self::local_node(bpos, ctx_byte);
        let mut x = [0i32; NUM_MIXER_INPUTS];

        // 20 hash models -> 40 inputs
        for m in 0..NUM_HASH_MODELS {
            let slot = &self.pool.slots[self.cur_slots[m]];
            let st = slot.states[node];
            let p = self.state_maps[m].p(st);
            x[m * 2] = self.tables.stretch[p as usize];

            let bslot = &self.pool.slots[self.base_slots[m]];
            if bslot.run_len > 0 {
                let rbit = (bslot.run_byte >> bpos) & 1;
                let conf = ((bslot.run_len.min(16) as i32) * 90).min(1500);
                x[m * 2 + 1] = if rbit != 0 { conf } else { -conf };
            } else {
                x[m * 2 + 1] = 0;
            }
        }

        let q = self.q_mode as usize;
        // Mode-isolated Order-0 & Order-1
        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let p0 = self.sm0.p(self.c0[q * 256 + i0]);
        x[40] = self.tables.stretch[p0 as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let p1 = self.sm1.p(self.c1[q * 65_536 + i1]);
        x[41] = self.tables.stretch[p1 as usize];

        // Internal Hash-Chain MatchModel (probabilities only)
        if self.match_len > 0 && self.match_pos < self.history.len() {
            let mbit = (self.history[self.match_pos] >> bpos) & 1;
            let conf = match self.match_len {
                1..=3 => 700,
                4..=7 => 1200,
                8..=15 => 1600,
                16..=31 => 1850,
                _ => 2000,
            };
            x[42] = if mbit != 0 { conf } else { -conf };
            x[43] = if mbit != 0 { 600 } else { -600 };
        } else {
            x[42] = 0;
            x[43] = 0;
        }

        let mcxt = self.mixer_context(bpos);
        let w = &self.weights[mcxt];
        let mut sum: i64 = 0;
        for k in 0..NUM_MIXER_INPUTS {
            sum += (x[k] as i64) * (w[k] as i64);
        }
        let pr_mix = ((sum >> 12) as i32).clamp(-2047, 2047);
        let p_mix = self.tables.squash_val(pr_mix);

        // Mode-isolated Dual APMs
        let apm1_ctx = q * 65_536 + i1;
        let (p_apm1, apm1_base, apm1_frac) = self.apm1.predict(apm1_ctx, pr_mix);

        let match_tier = (mcxt >> 3) & 3;
        let local_apm2 = ((self.cur_sac_tier.min(1) as usize) << 9)
            | (match_tier << 7)
            | (bpos << 4)
            | ((self.b1 >> 4) as usize);
        let apm2_ctx = q * 4_096 + local_apm2;
        let (p_apm2, apm2_base, apm2_frac) = self.apm2.predict(apm2_ctx, pr_mix);

        let p_final = ((p_mix + 2 * p_apm1 + 2 * p_apm2) / 5).clamp(1, 4095);
        (
            p_final,
            p_mix,
            mcxt,
            apm1_base,
            apm1_frac,
            apm2_base,
            apm2_frac,
            x,
        )
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
        bit: u8,
        p_mix: i32,
        mcxt: usize,
        apm1_base: usize,
        apm1_frac: i32,
        apm2_base: usize,
        apm2_frac: i32,
        x: &[i32; NUM_MIXER_INPUTS],
    ) {
        let node = Self::local_node(bpos, ctx_byte);
        for m in 0..NUM_HASH_MODELS {
            let st = self.pool.slots[self.cur_slots[m]].states[node];
            self.state_maps[m].update(st, bit);
            self.pool.slots[self.cur_slots[m]].states[node] =
                self.tables.nex[st as usize][bit as usize];
        }

        let q = self.q_mode as usize;
        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let idx0 = q * 256 + i0;
        let st0 = self.c0[idx0];
        self.sm0.update(st0, bit);
        self.c0[idx0] = self.tables.nex[st0 as usize][bit as usize];

        let idx1 = q * 65_536 + ((self.b1 as usize) << 8) + i0;
        let st1 = self.c1[idx1];
        self.sm1.update(st1, bit);
        self.c1[idx1] = self.tables.nex[st1 as usize][bit as usize];

        let err = ((bit as i32) << 12) - p_mix;
        let w = &mut self.weights[mcxt];
        for k in 0..NUM_MIXER_INPUTS {
            let dw = (err * x[k]) >> 16;
            w[k] = (w[k] + dw).clamp(-8192, 8192);
        }

        self.apm1.update(apm1_base, apm1_frac, bit, 2);
        self.apm2.update(apm2_base, apm2_frac, bit, 2);
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.base_slots[m]];
            if slot.run_len > 0 && slot.run_byte == byte {
                slot.run_len = slot.run_len.saturating_add(1);
            } else {
                slot.run_byte = byte;
                slot.run_len = 1;
            }
            slot.last_byte = byte;
        }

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

        // SUDP-L Dipoles (ASCII 32 vs 95) + J_base / Delta_morph tracking
        if byte.is_ascii_alphabetic() {
            let low = byte | 32;
            self.word0 = self.word0.wrapping_mul(37).wrapping_add(low as u32);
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
        } else if byte == b'_' || byte == b'-' {
            // Covalent weld: keep compound word0/cur_word alive
            self.dipole_type = 2;
            self.word0 = self.word0.wrapping_mul(37).wrapping_add(95);
            self.prev_punct = byte;
        } else {
            if self.word0 != 0 {
                self.word3 = self.word2;
                self.word2 = self.word1;
                self.word1 = self.word0;
                self.word0 = 0;
                self.word_len = 0;
                if self.cur_jbase_id != 0 {
                    self.prev_jbase_id = self.cur_jbase_id;
                }
                self.cur_word_len = 0;
            }
            self.dipole_type = if byte == b' ' || byte == b'\n' || byte == b'\r' || byte == b'\t' {
                1
            } else {
                0
            };
            self.prev_punct = byte;
        }

        // Q[x] 5-Mode Structural Isolation State Machine
        if byte == b'<' {
            self.xml_in_tag = 1;
            self.xml_tag_hash = 0;
        } else if byte == b'>' {
            self.xml_in_tag = 0;
        } else if self.xml_in_tag != 0 {
            self.xml_tag_hash = self.xml_tag_hash.wrapping_mul(31).wrapping_add(byte as u32);
        }

        if prev_b1 == b'{' && byte == b'{' {
            self.tmpl_depth = self.tmpl_depth.saturating_add(1).min(8);
        } else if prev_b1 == b'}' && byte == b'}' {
            self.tmpl_depth = self.tmpl_depth.saturating_sub(1);
        }

        if prev_b1 == b'[' && byte == b'[' {
            self.link_depth = self.link_depth.saturating_add(1).min(8);
        } else if prev_b1 == b']' && byte == b']' {
            self.link_depth = self.link_depth.saturating_sub(1);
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
        } else if self.link_depth > 0 {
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

        // Update active match
        if self.match_len > 0 && self.match_pos < pos && self.history[self.match_pos] == byte {
            self.match_pos += 1;
            self.match_len = self.match_len.saturating_add(1).min(255);
        } else {
            self.match_len = 0;
        }

        // 2-way hash-chain MatchModel (Order-12, Order-8, Order-4)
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
                & 0x001F_FFFF;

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
                & 0x001F_FFFF;

            let h4 = hash_u32(u32::from_le_bytes([
                self.history[pos - 3],
                self.history[pos - 2],
                self.history[pos - 1],
                self.history[pos],
            ])) as usize
                & 0x003F_FFFF;

            if self.match_len == 0 {
                let c12_pair = self.match_t12[h12];
                for &c12_u in &c12_pair {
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
                    let c8_pair = self.match_t8[h8];
                    for &c8_u in &c8_pair {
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
                    let c4 = self.match_t4[h4] as usize;
                    if c4 >= 3
                        && c4 < pos
                        && self.history[c4 - 3..=c4] == self.history[pos - 3..=pos]
                    {
                        self.match_pos = c4 + 1;
                        self.match_len = 4;
                    }
                }
            }

            self.match_t12[h12] = [pos as u32, self.match_t12[h12][0]];
            self.match_t8[h8] = [pos as u32, self.match_t8[h8][0]];
            self.match_t4[h4] = pos as u32;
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
        "[v7-pathA] 5-mode Q[x] + Micro-ULRI + O_score J_base (N_cryst=1200) + MatchModel | encoding {} B...",
        input.len()
    );
    let mut pred = Predictor::new(input.len());
    let mut enc = ArithEncoder::new(input.len() / 4 + 64);

    for (idx, &byte) in input.iter().enumerate() {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("  [enc] {} / {} MB...", idx / 1_000_000, input.len() / 1_000_000);
        }
        let mut ctx_byte = 0u8;
        for bpos in (0..8).rev() {
            let bit = (byte >> bpos) & 1;
            let (p_final, p_mix, mcxt, a1b, a1f, a2b, a2f, x) = pred.predict(bpos, ctx_byte);
            enc.encode_bit(bit, p_final);
            pred.update_bit(bpos, ctx_byte, bit, p_mix, mcxt, a1b, a1f, a2b, a2f, &x);
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(byte);
    }
    enc.finish()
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
            let (p_final, p_mix, mcxt, a1b, a1f, a2b, a2f, x) = pred.predict(bpos, ctx_byte);
            let bit = dec.decode_bit(p_final);
            pred.update_bit(bpos, ctx_byte, bit, p_mix, mcxt, a1b, a1f, a2b, a2f, &x);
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

    let (flags, payload): (u8, &[u8]) = if encoded.len() + 4 < raw_len {
        (FLAG_PAQ_V7, &encoded)
    } else {
        (FLAG_STORE, input)
    };

    let mut out = Vec::with_capacity(14 + payload.len() + 12);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_le_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_le_bytes());
    out.push(TOPOLOGY_RAW_AGNOSTIC);
    out.push(flags);
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    if flags == FLAG_PAQ_V7 {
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
    let expected_len = u32::from_le_bytes([
        data[trailer_off + 8],
        data[trailer_off + 9],
        data[trailer_off + 10],
        data[trailer_off + 11],
    ]) as usize;

    if expected_len != raw_len {
        return Err("Header/trailer length mismatch".to_string());
    }

    let raw = match flags {
        FLAG_STORE => data[14..trailer_off].to_vec(),
        FLAG_PAQ_V7 => {
            if trailer_off < 18 {
                return Err("Truncated PAQ v7 stream".to_string());
            }
            let enc_len = u32::from_le_bytes([data[14], data[15], data[16], data[17]]) as usize;
            if 18 + enc_len > trailer_off {
                return Err("Invalid PAQ v7 payload length".to_string());
            }
            decode_payload(&data[18..18 + enc_len], raw_len)
        }
        _ => return Err(format!("Unsupported .tsc flags: 0x{:02x}", flags)),
    };

    let actual_crc = crc32_ieee(&raw);
    if actual_crc != expected_crc {
        return Err(format!(
            "CRC32 mismatch: expected 0x{:08x}, got 0x{:08x}",
            expected_crc, actual_crc
        ));
    }
    Ok(raw)
}

fn print_usage() {
    eprintln!(
        "Noble .tsc Hutter CLI v7.0 (Path A: 5-Mode Q[x] + Micro-ULRI + O_score J_base + MatchModel)"
    );
    eprintln!("Usage:");
    eprintln!("  tsc_hutter c <input> <output.tsc>   Compress file");
    eprintln!("  tsc_hutter d <input.tsc> <output>   Decompress & verify CRC32");
    eprintln!("  tsc_hutter v <input>                Compress, decompress, and verify bit-exact parity");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        print_usage();
        process::exit(1);
    }

    match args[1].as_str() {
        "c" => {
            if args.len() != 4 {
                print_usage();
                process::exit(1);
            }
            let raw = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = compress_tsc(&raw);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &comp).unwrap_or_else(|e| {
                eprintln!("Error writing {}: {}", args[3], e);
                process::exit(1);
            });
            let ratio = (raw.len() as f64) / (comp.len().max(1) as f64);
            let bpc = (comp.len() as f64) * 8.0 / (raw.len().max(1) as f64);
            println!(
                "COMPRESSED: {} B -> {} B ({:.2}x, {:.3} bpc) in {:.2} ms",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                dt
            );
        }
        "d" => {
            if args.len() != 4 {
                print_usage();
                process::exit(1);
            }
            let comp = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let raw = decompress_tsc(&comp).unwrap_or_else(|e| {
                eprintln!("Decompression error: {}", e);
                process::exit(1);
            });
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &raw).unwrap_or_else(|e| {
                eprintln!("Error writing {}: {}", args[3], e);
                process::exit(1);
            });
            println!("DECOMPRESSED (CRC32 OK): {} B -> {} B in {:.2} ms", comp.len(), raw.len(), dt);
        }
        "v" => {
            let raw = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = compress_tsc(&raw);
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let dec = decompress_tsc(&comp).unwrap_or_else(|e| {
                eprintln!("Verification failed: {}", e);
                process::exit(1);
            });
            let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;

            if dec != raw {
                eprintln!("BIT-EXACT VERIFICATION FAILED!");
                process::exit(1);
            }
            let ratio = (raw.len() as f64) / (comp.len().max(1) as f64);
            let bpc = (comp.len() as f64) * 8.0 / (raw.len().max(1) as f64);
            println!(
                "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x, {:.3} bpc) | enc {:.2} ms, dec {:.2} ms",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                enc_ms,
                dec_ms
            );
        }
        _ => {
            print_usage();
            process::exit(1);
        }
    }
}
