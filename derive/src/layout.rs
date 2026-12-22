use proc_macro2::TokenStream;
use quote::{ToTokens, quote, quote_spanned};
use syn::{
    Attribute, Data, DeriveInput, Error, Field, Fields, GenericParam, Result, parse_quote,
    spanned::Spanned,
};

const CUSTOM_ENCODING: [&str; 2] = ["skip", "with"];

pub fn implement(input: &DeriveInput) -> Result<TokenStream> {
    let body = body(input)?;
    let mut generics = input.generics.clone();
    for parameter in &mut generics.params {
        if let GenericParam::Type(parameter) = parameter {
            parameter.bounds.push(parse_quote!(::rust_database::Layout));
        }
    }
    let (generics, arguments, bounds) = generics.split_for_impl();
    let name = &input.ident;
    Ok(quote! {
        impl #generics ::rust_database::Layout for #name #arguments #bounds {
            fn describe(shape: &mut ::rust_database::derived::Shape) {
                #body
            }
        }
    })
}

fn body(input: &DeriveInput) -> Result<TokenStream> {
    let attributes = serde(&input.attrs);
    let described = match &input.data {
        Data::Struct(data) => fields(&data.fields),
        Data::Enum(data) => data
            .variants
            .iter()
            .map(|variant| {
                let label = format!("|{}{}", serde(&variant.attrs), variant.ident);
                let fields = fields(&variant.fields);
                quote!(shape.text(#label); #fields)
            })
            .collect(),
        Data::Union(_) => return Err(Error::new(input.span(), "unions cannot be stored")),
    };
    Ok(quote!(shape.text(#attributes); #described))
}

fn fields(fields: &Fields) -> TokenStream {
    let described = fields.iter().enumerate().map(|(position, entry)| {
        let name = match &entry.ident {
            Some(name) => name.to_string(),
            None => position.to_string(),
        };
        field(&name, entry)
    });
    quote!(shape.text("{"); #(#described)* shape.text("}");)
}

fn field(name: &str, field: &Field) -> TokenStream {
    let attributes = serde(&field.attrs);
    let label = format!("{attributes}{name}:");
    let ty = &field.ty;
    let opaque = field.attrs.iter().any(|a| a.path().is_ident("opaque"));
    if opaque || CUSTOM_ENCODING.iter().any(|word| attributes.contains(word)) {
        let text = format!("{label}{};", compact(ty));
        return quote!(shape.text(#text););
    }
    quote_spanned! {ty.span()=>
        shape.text(#label);
        shape.nested::<#ty>();
        shape.text(";");
    }
}

fn serde(attributes: &[Attribute]) -> String {
    attributes
        .iter()
        .filter(|a| a.path().is_ident("serde"))
        .map(compact)
        .collect()
}

fn compact(tokens: &impl ToTokens) -> String {
    let text = tokens.to_token_stream().to_string();
    text.split_whitespace().collect()
}
