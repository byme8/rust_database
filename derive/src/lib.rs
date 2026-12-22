mod attributes;
mod layout;

use attributes::{Container, IndexKind, Member, NamedIndex};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Fields, Ident, Result, parse_macro_input, spanned::Spanned};

#[proc_macro_derive(Layout, attributes(opaque))]
pub fn derive_layout(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    layout::implement(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

#[proc_macro_derive(Entity, attributes(entity, index, unique, reference, opaque))]
pub fn derive_entity(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let Data::Struct(data) = &input.data else {
        return Err(Error::new(input.span(), "Entity needs a struct"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new(input.span(), "Entity needs named fields"));
    };
    if !input.generics.params.is_empty() {
        return Err(Error::new(
            input.generics.span(),
            "Entity cannot be generic",
        ));
    }
    let container = Container::parse(&input.attrs, input.ident.span())?;
    let members = fields
        .named
        .iter()
        .map(Member::parse)
        .collect::<Result<Vec<_>>>()?;

    let mut indexes = Vec::new();
    for member in &members {
        for kind in &member.indexes {
            let name = member.ident.to_string();
            indexes.push(index(&name, *kind, std::slice::from_ref(&member.ident))?);
        }
    }
    for NamedIndex { name, kind, fields } in &container.indexes {
        for field in fields {
            if !members.iter().any(|member| &member.ident == field) {
                return Err(Error::new(field.span(), "unknown field"));
            }
        }
        indexes.push(index(&name.to_string(), *kind, fields)?);
    }

    let links = members.iter().filter(|m| m.reference).map(|member| {
        let (ident, name) = (&member.ident, member.ident.to_string());
        quote!(::rust_database::derived::Reference::link(&self.#ident, #name))
    });
    let references = members.iter().filter(|m| m.reference).map(|member| {
        let (ty, name) = (&member.ty, member.ident.to_string());
        quote!((#name, <#ty as ::rust_database::derived::Reference>::TARGET))
    });

    let entity = &input.ident;
    let collection = &container.name;
    let version = container.version;
    let codec = |version: u32| format!("derived:{collection}:v{version}");
    let current = codec(version);
    let layout = layout::implement(input)?;
    let (previous, upgrade) = match &container.upgrade {
        Some(path) => ((1..version).map(codec).collect(), quote!(Some(#path))),
        None => (Vec::new(), quote!(None)),
    };

    Ok(quote! {
        #layout

        impl ::rust_database::Entity for #entity {
            const NAME: &'static str = #collection;
            const INDEXES: &'static [::rust_database::Index<Self>] = &[#(#indexes),*];
            const PREVIOUS_CODECS: &'static [&'static str] = &[#(#previous),*];
            const REFERENCES: &'static [(&'static str, &'static str)] = &[#(#references),*];
            fn codec_id() -> &'static str {
                static ID: ::std::sync::OnceLock<::std::string::String> =
                    ::std::sync::OnceLock::new();
                ID.get_or_init(|| ::rust_database::derived::fingerprinted::<Self>(#current))
            }
            fn links(&self) -> ::std::vec::Vec<::rust_database::Link> {
                let links: [::std::option::Option<::rust_database::Link>; _] = [#(#links),*];
                links.into_iter().flatten().collect()
            }
            fn encode(&self) -> ::rust_database::Result<::std::vec::Vec<u8>> {
                ::rust_database::derived::encode(#version, self)
            }
            fn decode(bytes: &[u8]) -> ::rust_database::Result<Self> {
                ::rust_database::derived::decode(#version, bytes, #upgrade)
            }
        }
    })
}

fn key(fields: &[Ident]) -> TokenStream {
    match fields {
        [only] => quote!(::rust_database::derived::index_key(&record.#only)),
        many => quote!(::rust_database::derived::index_key(&(#(&record.#many,)*))),
    }
}

fn index(name: &str, kind: IndexKind, fields: &[Ident]) -> Result<TokenStream> {
    let (descending, constructor) = match kind {
        IndexKind::Equal => (None, quote!(new)),
        IndexKind::Unique => (None, quote!(unique)),
        IndexKind::Ascending => (Some(false), quote!(partitioned)),
        IndexKind::Descending => (Some(true), quote!(partitioned)),
    };
    let names: Vec<_> = fields.iter().map(Ident::to_string).collect();
    let definition = names.join(",");
    let Some(descending) = descending else {
        let key = key(fields);
        return Ok(quote! {
            ::rust_database::Index::#constructor(#name, |record: &Self| #key)
                .defined_by(#definition)
        });
    };
    let (order, partition) = fields
        .split_last()
        .ok_or_else(|| Error::new(proc_macro2::Span::call_site(), "empty index"))?;
    let partition = match partition {
        [] => quote!(::std::vec::Vec::new()),
        fields => key(fields),
    };
    Ok(quote! {
        ::rust_database::Index::#constructor(#name, #descending, |record: &Self| {
            (#partition, ::rust_database::OrderKey::order_key(&record.#order))
        })
        .defined_by(#definition)
    })
}
