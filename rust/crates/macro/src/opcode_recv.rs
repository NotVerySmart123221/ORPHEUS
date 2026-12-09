use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, Ident, ItemFn, Token};
use syn::parse::Parser;
use syn::punctuated::Punctuated;

pub(crate) fn expand_recv(attr: TokenStream, item: TokenStream) -> TokenStream {
    let parser = Punctuated::<Ident, Token![,]>::parse_terminated;
    let variants = match parser.parse(attr) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            return syn::Error::new(
                proc_macro2::Span::call_site(),
                "#[recv(...)] requires at least one opcode variant",
            )
                .to_compile_error()
                .into();
        }
        Err(err) => return err.to_compile_error().into(),
    };

    let func = parse_macro_input!(item as ItemFn);
    let fn_ident = &func.sig.ident;

    let submits = variants.iter().map(|variant| {
        quote! {
            ::inventory::submit! {
                crate::server::RouteEntry {
                    opcode: Opcode::#variant,
                    handler: #fn_ident,
                }
            }
        }
    });

    quote! {
        #func

        #(#submits)*
    }
        .into()
}