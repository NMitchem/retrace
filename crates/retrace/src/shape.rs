//! M69: the first place where the two operands of a failing `assert_eq!` differ, where they are not numbers or texts: a field of a struct, an element of
//! a `Vec`, which variant an enum is, or how many elements there are. The types come from the program's debug info, of the assert's own instantiation
//! (`left: &T`, `right: &U`), and the values from its memory. What is found is always true of that memory: the two sides hold something else there.
use std::collections::HashMap;

type R<'a> = gimli::EndianSlice<'a, gimli::LittleEndian>;
type Ref = (usize, gimli::UnitOffset);
type Read<'a> = &'a mut dyn FnMut(u64, usize) -> Vec<u8>;

/// The most types that are read for one operand, and the most places that are compared.
const TYPES_MAX: usize = 50_000;
const PLACES_MAX: u64 = 4_000_000;
const DEPTH_MAX: u32 = 64;

/// `library` is that it is one of Rust's own, in `core`, `alloc`, `std` or the map that `std` is made with.
#[derive(Debug, Default)]
struct Type { name: String, size: u64, kind: Kind, of: Option<usize>, library: bool }

#[derive(Debug, Default)]
enum Kind {
    /// Of no kind that can be compared: a union, a type that is only declared.
    #[default]
    Unknown,
    Number,
    Struct(Vec<Member>),
    /// Where the tag lies, if there is one, and the variants. The one without a value is that of every other tag.
    Enum(Option<(u64, u64)>, Vec<Variant>),
    Array(u64),
    /// A reference, a `Box` or a raw pointer, by its name. `Type::of` is what it points to.
    Pointer,
}

#[derive(Debug)]
struct Member { name: String, at: u64, ty: usize }

#[derive(Debug)]
struct Variant { value: Option<u64>, name: String, fields: Option<Member> }

/// The types of both operands.
pub struct Operands { types: Vec<Type>, left: usize, right: usize }

/// What differs at a place.
#[derive(Debug, PartialEq, Eq)]
pub enum What {
    /// A number, a bool, a character or a float, of the Rust type `ty`.
    Value { ty: String, left: Vec<u8>, right: Vec<u8> },
    /// Two texts that differ in byte `i`.
    Text { left: Vec<u8>, right: Vec<u8>, i: usize },
    /// The bytes that say which variant it is.
    Variant { left: String, right: String },
    /// How many elements it has, or bytes where it is a text, of which one is then the start of the other.
    Length { left: u64, right: u64, text: bool },
}

/// A place in left: its path from the operand (`.1[3].name`), its address and size, and what both sides have there.
#[derive(Debug, PartialEq, Eq)]
pub struct Place { pub path: String, pub addr: u64, pub size: u64, pub what: What }

/// What a field of a type is before it is given its number.
#[derive(Default)]
struct Raw { tag: Option<gimli::DwTag>, name: String, size: Option<u64>, of: Option<Ref>, members: Vec<(String, u64, Ref)>, param: Option<Ref>, count: u64,
    discr: Option<(u64, Ref)>, variants: Option<Vec<(Option<u64>, Option<(String, u64, Ref)>)>>, names: Vec<(u64, String)> }

struct Reader<'a> { dwarf: gimli::Dwarf<R<'a>>, units: Vec<gimli::Unit<R<'a>>>, known: HashMap<(usize, usize), usize>, types: Vec<Type>, todo: Vec<(usize, Ref)>,
    /// Of each unit that a type was read in, where its entries of Rust's own begin and end.
    library: HashMap<usize, Vec<(usize, usize)>> }

/// The sections of a Mach-O file of debug info, by their names.
fn sections(file: &[u8]) -> Option<HashMap<&str, &[u8]>> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |at: usize| Some(u64::from_le_bytes(file.get(at..at + 8)?.try_into().ok()?) as usize);
    if u32_at(0)? != 0xfeed_facf { return None; }
    let (mut at, mut found) = (32, HashMap::new());
    for _ in 0..u32_at(16)? {
        let size = u32_at(at + 4)? as usize;
        if u32_at(at)? == 0x19 {
            for i in 0..u32_at(at + 64)? as usize {
                let s = at + 72 + 80 * i;
                let name = std::str::from_utf8(file.get(s..s + 16)?).ok()?.trim_end_matches('\0');
                let (len, offset) = (u64_at(s + 40)?, u32_at(s + 48)? as usize);
                if let Some(bytes) = file.get(offset..offset.checked_add(len)?) { found.insert(name, bytes); }
            }
        }
        at += size.max(8);
    }
    Some(found)
}

/// The types of `left` and `right` of the function that starts at `start`, an instantiation of `assert_failed`, by the debug info in `file`.
pub fn operands(file: &[u8], start: u64) -> Result<Operands, String> {
    let sections = sections(file).ok_or("the debug info is not a Mach-O file of 64 bits")?;
    let load = |id: gimli::SectionId| -> Result<R, gimli::Error> {
        let name: String = format!("__{}", &id.name()[1..]).chars().take(16).collect();
        Ok(gimli::EndianSlice::new(sections.get(name.as_str()).copied().unwrap_or_default(), gimli::LittleEndian))
    };
    let mut reader = Reader { dwarf: gimli::Dwarf::load(load).map_err(unread)?, units: Vec::new(), known: HashMap::new(), types: Vec::new(), todo: Vec::new(), library: HashMap::new() };
    reader.operands(start).map_err(unread)?.ok_or_else(|| "the debug info does not have the types of both operands".to_string())
}

fn unread(e: gimli::Error) -> String { format!("the debug info could not be read: {e}") }

impl<'a> Reader<'a> {
    fn operands(&mut self, start: u64) -> Result<Option<Operands>, gimli::Error> {
        let mut headers = self.dwarf.units();
        while let Some(header) = headers.next()? { self.units.push(self.dwarf.unit(header)?); }
        for u in 0..self.units.len() {
            let mut ranges = self.dwarf.unit_ranges(&self.units[u])?;
            let mut within = false;
            while let Some(range) = ranges.next()? { within |= (range.begin..range.end).contains(&start); }
            if !within { continue; }
            let Some(at) = self.function(u, start)? else { continue };
            let (Some(left), Some(right)) = (self.parameter((u, at), "left")?, self.parameter((u, at), "right")?) else { continue };
            let (left, right) = (self.number_of(left), self.number_of(right));
            while let Some((id, at)) = self.todo.pop() {
                if self.types.len() > TYPES_MAX { return Ok(None); }
                let (raw, library) = (self.raw(at)?, self.is_of_the_library(at)?);
                self.types[id] = Type { library, ..self.filled(raw) };
            }
            // Each is a reference to the operand.
            let (Some(left), Some(right)) = (self.types[left].of, self.types[right].of) else { return Ok(None) };
            return Ok(Some(Operands { types: std::mem::take(&mut self.types), left, right }));
        }
        Ok(None)
    }

    /// Whether the entry at `at` lies in a namespace of Rust's own libraries.
    fn is_of_the_library(&mut self, at: Ref) -> Result<bool, gimli::Error> {
        if !self.library.contains_key(&at.0) {
            let (mut found, mut began) = (Vec::new(), None);
            let mut tree = self.units[at.0].entries_tree(None)?;
            let mut children = tree.root()?.children();
            while let Some(child) = children.next()? {
                let entry = child.entry();
                if let Some(began) = began.take() { found.push((began, entry.offset().0)); }
                if entry.tag() == gimli::DW_TAG_namespace && matches!(self.name(at.0, entry)?.as_str(), "core" | "alloc" | "std" | "hashbrown") { began = Some(entry.offset().0); }
            }
            if let Some(began) = began { found.push((began, usize::MAX)); }
            self.library.insert(at.0, found);
        }
        Ok(self.library[&at.0].iter().any(|&(began, end)| (began..end).contains(&at.1.0)))
    }

    /// The entry of the function that starts at `start`.
    fn function(&self, u: usize, start: u64) -> Result<Option<gimli::UnitOffset>, gimli::Error> {
        let unit = &self.units[u];
        let mut entries = unit.entries();
        while let Some((_, entry)) = entries.next_dfs()? {
            if entry.tag() != gimli::DW_TAG_subprogram { continue; }
            let Some(low) = entry.attr_value(gimli::DW_AT_low_pc)? else { continue };
            if self.dwarf.attr_address(unit, low)? == Some(start) { return Ok(Some(entry.offset())); }
        }
        Ok(None)
    }

    /// The type of the parameter `name` of the function at `at`.
    fn parameter(&self, at: Ref, name: &str) -> Result<Option<Ref>, gimli::Error> {
        let mut tree = self.units[at.0].entries_tree(Some(at.1))?;
        let mut children = tree.root()?.children();
        while let Some(child) = children.next()? {
            let entry = child.entry();
            if entry.tag() != gimli::DW_TAG_formal_parameter { continue; }
            // Of a function that is kept as an instance the name and the type are those of its origin.
            let origin = self.reference(at.0, entry, gimli::DW_AT_abstract_origin)?;
            let (mut its, mut ty) = (self.name(at.0, entry)?, self.reference(at.0, entry, gimli::DW_AT_type)?);
            if let Some(origin) = origin {
                let entry = self.units[origin.0].entry(origin.1)?;
                if its.is_empty() { its = self.name(origin.0, &entry)?; }
                if ty.is_none() { ty = self.reference(origin.0, &entry, gimli::DW_AT_type)?; }
            }
            if its == name { return Ok(ty); }
        }
        Ok(None)
    }

    fn name(&self, u: usize, entry: &gimli::DebuggingInformationEntry<R<'a>>) -> Result<String, gimli::Error> {
        Ok(match entry.attr_value(gimli::DW_AT_name)? { Some(v) => self.dwarf.attr_string(&self.units[u], v)?.to_string_lossy().into_owned(), None => String::new() })
    }

    fn reference(&self, u: usize, entry: &gimli::DebuggingInformationEntry<R<'a>>, attribute: gimli::DwAt) -> Result<Option<Ref>, gimli::Error> {
        Ok(match entry.attr_value(attribute)? {
            Some(gimli::AttributeValue::UnitRef(at)) => Some((u, at)),
            Some(gimli::AttributeValue::DebugInfoRef(at)) => self.units.iter().enumerate().find_map(|(u, unit)| Some((u, at.to_unit_offset(&unit.header)?))),
            _ => None,
        })
    }

    /// The number of the type at `at`, which is read later if it is new.
    fn number_of(&mut self, at: Ref) -> usize {
        let next = self.types.len();
        let id = *self.known.entry((at.0, at.1.0)).or_insert(next);
        if id == next { self.types.push(Type::default()); self.todo.push((id, at)); }
        id
    }

    /// The member or the variant's type at `entry`: its name, where it lies, and its type.
    fn member(&self, u: usize, entry: &gimli::DebuggingInformationEntry<R<'a>>) -> Result<Option<(String, u64, Ref)>, gimli::Error> {
        let at = entry.attr_value(gimli::DW_AT_data_member_location)?.and_then(|v| v.udata_value()).unwrap_or(0);
        Ok(self.reference(u, entry, gimli::DW_AT_type)?.map(|ty| (ty, at)).map(|(ty, at)| (self.name(u, entry).unwrap_or_default(), at, ty)))
    }

    fn raw(&self, at: Ref) -> Result<Raw, gimli::Error> {
        let u = at.0;
        let mut tree = self.units[u].entries_tree(Some(at.1))?;
        let root = tree.root()?;
        let entry = root.entry();
        let number = |entry: &gimli::DebuggingInformationEntry<R<'a>>, attribute| -> Result<Option<u64>, gimli::Error> {
            Ok(entry.attr_value(attribute)?.and_then(|v| v.udata_value().or_else(|| v.sdata_value().map(|n| n as u64))))
        };
        let mut raw = Raw { tag: Some(entry.tag()), name: self.name(u, entry)?, size: number(entry, gimli::DW_AT_byte_size)?, of: self.reference(u, entry, gimli::DW_AT_type)?, ..Raw::default() };
        let mut children = root.children();
        while let Some(child) = children.next()? {
            let entry = child.entry();
            match entry.tag() {
                gimli::DW_TAG_member => raw.members.extend(self.member(u, entry)?),
                gimli::DW_TAG_template_type_parameter if raw.param.is_none() => raw.param = self.reference(u, entry, gimli::DW_AT_type)?,
                gimli::DW_TAG_subrange_type => raw.count = match number(entry, gimli::DW_AT_count)? { Some(n) => n, None => number(entry, gimli::DW_AT_upper_bound)?.map_or(0, |n| n.wrapping_add(1)) },
                gimli::DW_TAG_enumerator => if let Some(value) = number(entry, gimli::DW_AT_const_value)? { raw.names.push((value, self.name(u, entry)?)); },
                gimli::DW_TAG_variant_part => {
                    if let Some((u, discr)) = self.reference(u, entry, gimli::DW_AT_discr)? { raw.discr = self.member(u, &self.units[u].entry(discr)?)?.map(|(_, at, ty)| (at, ty)); }
                    let mut variants = Vec::new();
                    let mut parts = child.children();
                    while let Some(part) = parts.next()? {
                        if part.entry().tag() != gimli::DW_TAG_variant { continue; }
                        let value = number(part.entry(), gimli::DW_AT_discr_value)?;
                        let (mut inner, mut fields) = (part.children(), None);
                        while let Some(one) = inner.next()? { if one.entry().tag() == gimli::DW_TAG_member { fields = self.member(u, one.entry())?; } }
                        variants.push((value, fields));
                    }
                    raw.variants = Some(variants);
                }
                _ => {}
            }
        }
        Ok(raw)
    }

    fn filled(&mut self, raw: Raw) -> Type {
        let member = |s: &mut Self, (name, at, ty): (String, u64, Ref)| Member { name, at, ty: s.number_of(ty) };
        let of = raw.of.or(raw.param).map(|ty| self.number_of(ty));
        let (mut size, mut kind) = (raw.size.unwrap_or(0), Kind::Unknown);
        match raw.tag {
            Some(gimli::DW_TAG_base_type) => kind = Kind::Number,
            Some(gimli::DW_TAG_pointer_type) => (size, kind) = (8, Kind::Pointer),
            Some(gimli::DW_TAG_array_type) => kind = Kind::Array(raw.count),
            Some(gimli::DW_TAG_enumeration_type) => kind = Kind::Enum(Some((0, size)), raw.names.into_iter().map(|(value, name)| Variant { value: Some(value), name, fields: None }).collect()),
            Some(gimli::DW_TAG_structure_type) => kind = match raw.variants {
                // The tag's own type says how wide it is, and is asked for when a value is read.
                Some(variants) => {
                    let tag = raw.discr.map(|(at, ty)| (at, self.width_of(ty)));
                    Kind::Enum(tag, variants.into_iter().map(|(value, fields)| { let fields = fields.map(|m| member(self, m)); Variant { value, name: fields.as_ref().map_or(String::new(), |m| m.name.clone()), fields } }).collect())
                }
                None => Kind::Struct(raw.members.into_iter().map(|m| member(self, m)).collect()),
            },
            _ => {}
        }
        Type { name: raw.name, size, kind, of, library: false }
    }

    fn width_of(&self, at: Ref) -> u64 { self.raw(at).ok().and_then(|raw| raw.size).unwrap_or(0) }
}

/// Elements that lie one after the other: where, how many, their type, and where their number is. A text's are bytes.
struct Row { at: u64, len: u64, of: usize, len_at: Option<u64>, text: bool }

/// What a comparison of two places gave. `Unsure` is a pair that has parts which can't be compared, and no others that differ.
enum Found { Same, Unsure, At(Box<Place>) }

struct Walk<'t, 'r> { types: &'t [Type], read: Read<'r>, places: u64 }

impl Operands {
    /// The first place, in the order in which the fields are declared, at which the values at `left` and `right` differ. `None` where none that can be
    /// compared does.
    pub fn first_difference(&self, (left, right): (u64, u64), read: Read) -> Option<Place> {
        let mut walk = Walk { types: &self.types, read, places: 0 };
        match walk.compare((self.left, left), (self.right, right), "", 0) { Found::At(place) => Some(*place), _ => None }
    }
}

impl Walk<'_, '_> {
    fn word(&mut self, at: u64, size: u64) -> Option<u64> {
        let bytes = (self.read)(at, size.min(8) as usize);
        if bytes.is_empty() || bytes.len() < size.min(8) as usize { return None; }
        Some(bytes.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b)))
    }

    fn member(&self, ty: usize, name: &str) -> Option<&Member> { match &self.types[ty].kind { Kind::Struct(members) => members.iter().find(|m| m.name == name), _ => None } }

    /// The first pointer that lies inside the type, and where.
    fn pointer_in(&self, ty: usize, depth: u32) -> Option<(u64, usize)> {
        match &self.types[ty].kind {
            Kind::Pointer => Some((0, ty)),
            Kind::Struct(members) if depth < 8 => members.iter().find_map(|m| self.pointer_in(m.ty, depth + 1).map(|(at, ty)| (m.at + at, ty))),
            _ => None,
        }
    }

    /// Whether the type is one of these, by its own name without its module.
    fn is_called(&self, ty: usize, names: &[&str]) -> bool {
        let name = &self.types[ty].name;
        let bare = name.split('<').next().unwrap_or(name).rsplit("::").next().unwrap_or(name);
        name.contains('<') && names.contains(&bare)
    }

    /// Past references, boxes and counted pointers to what they point to, which is what `==` compares.
    fn pointee(&mut self, (mut ty, mut at): (usize, u64)) -> Option<(usize, u64)> {
        for _ in 0..16 {
            let t = &self.types[ty];
            match &t.kind {
                Kind::Pointer if t.name.starts_with('&') || self.is_called(ty, &["Box"]) => { let to = t.of?; at = self.word(at, 8)?; ty = to; }
                Kind::Struct(_) if self.is_called(ty, &["Rc", "Arc"]) => {
                    let (off, pointer) = self.pointer_in(self.member(ty, "ptr")?.ty, 0).map(|(off, p)| (off + self.member(ty, "ptr").map_or(0, |m| m.at), p))?;
                    let inner = self.types[pointer].of?;
                    let value = self.member(inner, "value").or_else(|| self.member(inner, "data")).map(|m| (m.ty, m.at))?;
                    at = self.word(at + off, 8)? + value.1;
                    ty = value.0;
                }
                _ => return Some((ty, at)),
            }
        }
        None
    }

    fn row(&mut self, ty: usize, at: u64) -> Option<Row> {
        if let Kind::Array(len) = self.types[ty].kind { return Some(Row { at, len, of: self.types[ty].of?, len_at: None, text: false }); }
        if let (Some(data), Some(len)) = (self.member(ty, "data_ptr").map(|m| (m.at, m.ty)), self.member(ty, "length").map(|m| m.at)) {
            let name = self.types[ty].name.trim_start_matches("&mut ").trim_start_matches('&');
            let text = name == "str" || self.is_called(ty, &["Box"]) && name.contains("<str");
            let of = self.types[data.1].of?;
            return Some(Row { at: self.word(at + data.0, 8)?, len: self.word(at + len, 8)?, of, len_at: Some(at + len), text });
        }
        if self.types[ty].name == "String" || self.types[ty].name.ends_with("::String") {
            let (off, vec) = self.member(ty, "vec").map(|m| (m.at, m.ty))?;
            return Some(Row { text: true, ..self.row(vec, at + off)? });
        }
        if !self.is_called(ty, &["Vec"]) { return None; }
        let (buf, len) = (self.member(ty, "buf").map(|m| (m.at, m.ty))?, self.member(ty, "len")?.at);
        let (off, _) = self.pointer_in(buf.1, 0)?;
        Some(Row { at: self.word(at + buf.0 + off, 8)?, len: self.word(at + len, 8)?, of: self.types[ty].of?, len_at: Some(at + len), text: false })
    }

    /// Whether `==` of the struct can't be told from its fields: it holds a raw pointer, one of the library's anywhere in itself, as a map does, and
    /// another in a field of its own. What the program's own types inside one of the library's hold is their own matter.
    fn is_closed(&self, ty: usize) -> bool {
        let Kind::Struct(members) = &self.types[ty].kind else { return false };
        members.iter().any(|m| self.is_raw(m.ty, 0, self.types[ty].library))
    }

    fn is_raw(&self, ty: usize, depth: u32, within: bool) -> bool {
        if self.is_called(ty, &["Vec", "Rc", "Arc", "Box"]) || self.types[ty].name == "String" || self.member(ty, "data_ptr").is_some() { return false; }
        let open = |ty: usize| within && depth < 16 && self.is_raw(ty, depth + 1, within);
        match &self.types[ty].kind {
            Kind::Pointer => !self.types[ty].name.starts_with('&'),
            _ if self.is_called(ty, &["NonNull", "Unique", "AtomicPtr"]) => true,
            // The variants' own structs lie in the enum's namespace.
            Kind::Struct(members) => self.types[ty].library && members.iter().any(|m| open(m.ty)),
            Kind::Enum(_, variants) => self.types[ty].library && variants.iter().filter_map(|v| v.fields.as_ref()).any(|m| open(m.ty)),
            Kind::Array(_) => self.types[ty].of.is_some_and(open),
            Kind::Number | Kind::Unknown => false,
        }
    }

    fn compare(&mut self, left: (usize, u64), right: (usize, u64), path: &str, depth: u32) -> Found {
        self.places += 1;
        if depth > DEPTH_MAX || self.places > PLACES_MAX { return Found::Unsure; }
        let (Some((lt, l)), Some((rt, r))) = (self.pointee(left), self.pointee(right)) else { return Found::Unsure };
        let at = |addr: u64, size: u64, what: What| Found::At(Box::new(Place { path: path.to_string(), addr, size, what }));
        if let (Some(a), Some(b)) = (self.row(lt, l), self.row(rt, r)) { return self.rows(&a, &b, path, depth); }
        if self.types[lt].name != self.types[rt].name || self.types[lt].size != self.types[rt].size || self.is_closed(lt) { return Found::Unsure; }
        let types = self.types;
        let size = types[lt].size;
        match &types[lt].kind {
            Kind::Number if size == 0 => Found::Same,
            Kind::Number => {
                let (a, b) = ((self.read)(l, size as usize), (self.read)(r, size as usize));
                if a.len() < size as usize || b.len() < size as usize { return Found::Unsure; }
                let ty = types[lt].name.clone();
                // 0.0 is -0.0, and no NaN is another.
                let float = |v: &[u8]| match (ty.as_str(), v.len()) { ("f32", 4) => Some(f64::from(f32::from_le_bytes(v.try_into().ok()?))), ("f64", 8) => Some(f64::from_le_bytes(v.try_into().ok()?)), _ => None };
                let same = match (float(&a), float(&b)) { (Some(a), Some(b)) => a == b, _ => a == b };
                if same { Found::Same } else { at(l, size, What::Value { ty, left: a, right: b }) }
            }
            Kind::Struct(members) => self.members(members, (l, r), path, depth),
            Kind::Enum(tag, variants) => {
                let (a, b) = match tag {
                    Some((off, size)) => match (self.word(l + off, *size), self.word(r + off, *size)) { (Some(a), Some(b)) => (variant(variants, a, *size), variant(variants, b, *size)), _ => return Found::Unsure },
                    None => (variants.first(), variants.first()),
                };
                let (Some(a), Some(b)) = (a, b) else { return Found::Unsure };
                if a.name != b.name {
                    let Some((off, size)) = tag else { return Found::Unsure };
                    return at(l + off, *size, What::Variant { left: a.name.clone(), right: b.name.clone() });
                }
                let Some(fields) = &a.fields else { return Found::Same };
                let Kind::Struct(members) = &types[fields.ty].kind else { return Found::Same };
                // The only field of `Some`, `Ok` or `Err` is called by the variant's name.
                let path = format!("{path}.{}", a.name);
                match &members[..] {
                    [one] if one.name == "__0" => self.compare((one.ty, l + fields.at + one.at), (one.ty, r + fields.at + one.at), &path, depth + 1),
                    _ => self.members(members, (l + fields.at, r + fields.at), &path, depth),
                }
            }
            Kind::Array(_) | Kind::Pointer | Kind::Unknown => Found::Unsure,
        }
    }

    fn members(&mut self, members: &[Member], (l, r): (u64, u64), path: &str, depth: u32) -> Found {
        let mut all = Found::Same;
        for m in members {
            let name = m.name.trim_start_matches("__");
            match self.compare((m.ty, l + m.at), (m.ty, r + m.at), &format!("{path}.{name}"), depth + 1) {
                Found::Same => {}
                Found::Unsure => all = Found::Unsure,
                found => return found,
            }
        }
        all
    }

    fn rows(&mut self, a: &Row, b: &Row, path: &str, depth: u32) -> Found {
        let (len, size) = (a.len.min(b.len), self.types[a.of].size);
        let length = |text| match a.len_at {
            Some(addr) if a.len != b.len => Found::At(Box::new(Place { path: path.to_string(), addr, size: 8, what: What::Length { left: a.len, right: b.len, text } })),
            _ if a.len != b.len => Found::Unsure,
            _ => Found::Same,
        };
        // Of a text, or of other bytes, all are read at once.
        let bytes = size == 1 && matches!(self.types[a.of].kind, Kind::Number) && self.types[a.of].name == self.types[b.of].name;
        if bytes {
            let whole = |n: u64| n.min(1 << 30) as usize;
            let (x, y) = ((self.read)(a.at, whole(a.len)), (self.read)(b.at, whole(b.len)));
            if (x.len() as u64, y.len() as u64) != (a.len, b.len) { return Found::Unsure; }
            let Some(i) = x.iter().zip(&y).position(|(x, y)| x != y) else { return length(a.text && b.text) };
            let (addr, text) = (a.at + i as u64, a.text && b.text);
            let (path, what) = if text { (path.to_string(), What::Text { left: x, right: y, i }) } else { (format!("{path}[{i}]"), What::Value { ty: self.types[a.of].name.clone(), left: vec![x[i]], right: vec![y[i]] }) };
            return Found::At(Box::new(Place { path, addr, size: 1, what }));
        }
        let mut all = Found::Same;
        let other = self.types[b.of].size;
        for i in 0..if size == 0 { 0 } else { len } {
            if self.places > PLACES_MAX { return Found::Unsure; }
            match self.compare((a.of, a.at + i * size), (b.of, b.at + i * other), &format!("{path}[{i}]"), depth + 1) {
                Found::Same => {}
                Found::Unsure => all = Found::Unsure,
                found => return found,
            }
        }
        match length(false) { Found::Same => all, found => found }
    }
}

/// The variant whose tag holds `value`, in `size` bytes.
fn variant(variants: &[Variant], value: u64, size: u64) -> Option<&Variant> {
    let low = if size >= 8 { u64::MAX } else { (1 << (8 * size)) - 1 };
    variants.iter().find(|v| v.value.is_some_and(|v| v & low == value & low)).or_else(|| variants.iter().find(|v| v.value.is_none()))
}
