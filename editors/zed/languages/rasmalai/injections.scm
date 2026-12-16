;-highlight pattern string arguments to Pattern.compile, tryCompile, and
; literalText with the regex grammar. A string with interpolation keeps
; its fragments highlighted; the frontend still treats such patterns as
; dynamic and skips literal validation for them.

((call_expression
   function: (member_expression
                object: (expression (identifier) @_obj (#eq? @_obj "Pattern"))
                member: (identifier) @_m (#any-of? @_m "compile" "tryCompile" "literalText"))
   (argument_list
     (argument
       (expression
         (string_literal
           (string_fragment) @injection.content)))))
 (#set! injection.language "regex"))
