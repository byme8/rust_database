use proc_macro2::Span;
use syn::{
    Attribute, Error, Field, Ident, LitInt, LitStr, Path, Result, Token, parenthesized,
    punctuated::Punctuated,
};

#[derive(Clone, Copy)]
pub enum IndexKind {
    Equal,
    Unique,
    Ascending,
    Descending,
}

pub struct NamedIndex {
    pub name: Ident,
    pub kind: IndexKind,
    pub fields: Vec<Ident>,
}

pub struct Container {
    pub name: String,
    pub version: u32,
    pub upgrade: Option<Path>,
    pub indexes: Vec<NamedIndex>,
}

impl Container {
    pub fn parse(attributes: &[Attribute], span: Span) -> Result<Self> {
        let mut name = None;
        let mut version = 1;
        let mut upgrade = None;
        let mut indexes = Vec::new();
        for attribute in attributes.iter().filter(|a| a.path().is_ident("entity")) {
            attribute.parse_nested_meta(|meta| {
                let kind = match meta.path.get_ident().map(Ident::to_string).as_deref() {
                    Some("name") => {
                        name = Some(meta.value()?.parse::<LitStr>()?.value());
                        return Ok(());
                    }
                    Some("version") => {
                        let literal: LitInt = meta.value()?.parse()?;
                        version = literal.base10_parse()?;
                        if version == 0 {
                            return Err(Error::new(literal.span(), "versions start at 1"));
                        }
                        return Ok(());
                    }
                    Some("upgrade") => {
                        upgrade = Some(meta.value()?.parse::<Path>()?);
                        return Ok(());
                    }
                    Some("index") => IndexKind::Equal,
                    Some("unique") => IndexKind::Unique,
                    Some("ascending") => IndexKind::Ascending,
                    Some("descending") => IndexKind::Descending,
                    _ => return Err(meta.error("unknown entity option")),
                };
                meta.parse_nested_meta(|entry| {
                    let content;
                    let assigned = entry.value()?;
                    parenthesized!(content in assigned);
                    let fields = Punctuated::<Ident, Token![,]>::parse_terminated(&content)?;
                    if fields.is_empty() {
                        return Err(entry.error("an index needs at least one field"));
                    }
                    indexes.push(NamedIndex {
                        name: entry.path.require_ident()?.clone(),
                        kind,
                        fields: fields.into_iter().collect(),
                    });
                    Ok(())
                })
            })?;
        }
        Ok(Self {
            name: name.ok_or_else(|| Error::new(span, "missing #[entity(name = \"...\")]"))?,
            version,
            upgrade,
            indexes,
        })
    }
}

pub struct Member {
    pub ident: Ident,
    pub ty: syn::Type,
    pub indexes: Vec<IndexKind>,
    pub reference: bool,
}

impl Member {
    pub fn parse(field: &Field) -> Result<Self> {
        let mut member = Self {
            ident: field
                .ident
                .clone()
                .ok_or_else(|| Error::new_spanned(field, "expected a named field"))?,
            ty: field.ty.clone(),
            indexes: Vec::new(),
            reference: false,
        };
        for attribute in &field.attrs {
            let path = attribute.path();
            if path.is_ident("index") {
                attribute.meta.require_path_only()?;
                member.indexes.push(IndexKind::Equal);
            } else if path.is_ident("unique") {
                attribute.meta.require_path_only()?;
                member.indexes.push(IndexKind::Unique);
            } else if path.is_ident("reference") {
                attribute.meta.require_path_only()?;
                member.reference = true;
            }
        }
        Ok(member)
    }
}
