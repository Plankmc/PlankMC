//! # plank-macros
//!
//! **Layer:** foundation.
//!
//! Derive macros for `plank-protocol`:
//!
//! * `#[derive(Encode)]` / `#[derive(Decode)]` on structs encode/decode every field in
//!   declaration order using the field's own `Encode`/`Decode` implementation. Wire semantics
//!   are therefore chosen by field *types* (`VarInt`, `Option<T>`, `PrefixedVec<T>`, ...).
//! * `#[derive(Packet)]` with `#[packet(id = path::TO::CONST)]` implements `Packet` and its
//!   numeric id, taken from the generated packet id tables.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Index, parse_macro_input};

/// Derives `plank_protocol::Encode` for a struct.
#[proc_macro_derive(Encode)]
pub fn derive_encode(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_encode(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `plank_protocol::Decode` for a struct.
#[proc_macro_derive(Decode)]
pub fn derive_decode(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_decode(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `plank_protocol::Packet` from a `#[packet(id = ...)]` attribute.
#[proc_macro_derive(Packet, attributes(packet))]
pub fn derive_packet(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_packet(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn struct_fields(input: &DeriveInput) -> syn::Result<&Fields> {
    match &input.data {
        Data::Struct(data) => Ok(&data.fields),
        _ => Err(syn::Error::new_spanned(
            &input.ident,
            "protocol derives only support structs",
        )),
    }
}

fn expand_encode(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let writes: Vec<TokenStream2> = match struct_fields(input)? {
        Fields::Named(fields) => fields
            .named
            .iter()
            .map(|f| {
                let ident = &f.ident;
                quote! { ::plank_protocol::Encode::encode(&self.#ident, out)?; }
            })
            .collect(),
        Fields::Unnamed(fields) => (0..fields.unnamed.len())
            .map(|i| {
                let index = Index::from(i);
                quote! { ::plank_protocol::Encode::encode(&self.#index, out)?; }
            })
            .collect(),
        Fields::Unit => Vec::new(),
    };
    let out_ident = if writes.is_empty() {
        quote!(_out)
    } else {
        quote!(out)
    };
    Ok(quote! {
        impl #impl_generics ::plank_protocol::Encode for #name #ty_generics #where_clause {
            fn encode(&self, #out_ident: &mut ::std::vec::Vec<u8>)
                -> ::core::result::Result<(), ::plank_protocol::EncodeError>
            {
                #(#writes)*
                Ok(())
            }
        }
    })
}

fn expand_decode(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let fields = struct_fields(input)?;
    let construct = match fields {
        Fields::Named(fields) => {
            let reads = fields.named.iter().map(|f| {
                let ident = &f.ident;
                quote! { #ident: ::plank_protocol::Decode::decode(input)? }
            });
            quote! { Self { #(#reads),* } }
        }
        Fields::Unnamed(fields) => {
            let reads = fields
                .unnamed
                .iter()
                .map(|_| quote! { ::plank_protocol::Decode::decode(input)? });
            quote! { Self(#(#reads),*) }
        }
        Fields::Unit => quote! { Self },
    };
    let input_ident = if fields.is_empty() {
        quote!(_input)
    } else {
        quote!(input)
    };
    Ok(quote! {
        impl #impl_generics ::plank_protocol::Decode for #name #ty_generics #where_clause {
            fn decode(#input_ident: &mut &[u8])
                -> ::core::result::Result<Self, ::plank_protocol::DecodeError>
            {
                Ok(#construct)
            }
        }
    })
}

fn expand_packet(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let mut id = None;
    for attr in &input.attrs {
        if attr.path().is_ident("packet") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("id") {
                    id = Some(meta.value()?.parse::<syn::Expr>()?);
                    Ok(())
                } else {
                    Err(meta.error("expected `id = <expr>`"))
                }
            })?;
        }
    }
    let id =
        id.ok_or_else(|| syn::Error::new_spanned(name, "missing #[packet(id = ...)] attribute"))?;
    let display = name.to_string();
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::plank_protocol::Packet for #name #ty_generics #where_clause {
            const ID: i32 = #id;
            const NAME: &'static str = #display;
        }
    })
}
