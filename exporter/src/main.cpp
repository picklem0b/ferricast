#include "clang/AST/ASTConsumer.h"
#include "clang/AST/ASTContext.h"
#include "clang/AST/Decl.h"
#include "clang/AST/Expr.h"
#include "clang/AST/RecursiveASTVisitor.h"
#include "clang/AST/Stmt.h"
#include "clang/Basic/SourceManager.h"
#include "clang/Basic/TargetInfo.h"
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Frontend/FrontendAction.h"
#include "clang/Lex/Lexer.h"
#include "clang/Lex/PPCallbacks.h"
#include "clang/Lex/Preprocessor.h"
#include "clang/Tooling/CompilationDatabase.h"
#include "clang/Tooling/JSONCompilationDatabase.h"
#include "clang/Tooling/Tooling.h"
#include "llvm/ADT/APSInt.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/raw_ostream.h"

#include <algorithm>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <vector>

namespace {

using llvm::json::Array;
using llvm::json::Object;
using llvm::json::Value;

/// The TIR stores one `i64` per constant. A signed constant keeps its sign, an
/// unsigned constant keeps its value (so `4000000000u` is not sign-extended to
/// a negative number), and an unsigned 64-bit constant that does not fit `i64`
/// keeps its bit pattern, which the translator renders back at its own width.
std::int64_t constant_value(const llvm::APInt &value, bool is_unsigned) {
  return is_unsigned ? static_cast<std::int64_t>(value.getZExtValue())
                     : value.getSExtValue();
}

std::int64_t constant_value(const llvm::APSInt &value) {
  return constant_value(value, value.isUnsigned());
}

/// The exported name of a record or enum: its own name, or the typedef that
/// declares an anonymous one. Empty when the tag has neither, which the type
/// table reports as unknown instead of as a type with no name.
std::string tag_name(const clang::TagDecl *decl) {
  std::string name = decl->getNameAsString();
  if (name.empty()) {
    if (const auto *typedef_decl = decl->getTypedefNameForAnonDecl()) {
      name = typedef_decl->getNameAsString();
    }
  }
  return name;
}

struct AstState {
  std::vector<Object> units;
  std::optional<Object> target;
  /// Macro names the export defined: command-line defines and the ones the
  /// source defined. The generated crate makes the feature atoms among them
  /// its default features, because they name the configuration that was read.
  std::vector<std::string> defines;
  /// Set when a translation unit was read but cannot be exported. The units
  /// that were accepted are discarded: a partial export would be translated
  /// and verified as if the refused unit did not exist.
  std::string refused;
};

Object scalar(const char *kind, const char *spelling) {
  Object type;
  type["kind"] = kind;
  if (spelling != nullptr) {
    type["spelling"] = spelling;
  }
  return type;
}

Object span_json(clang::SourceLocation location, clang::ASTContext &context) {
  Object span;
  auto &source = context.getSourceManager();
  auto presumed = source.getPresumedLoc(location);
  if (presumed.isInvalid()) {
    span["file"] = "<unknown>";
    span["line"] = 0;
    span["column"] = 0;
    return span;
  }
  span["file"] = presumed.getFilename();
  span["line"] = presumed.getLine();
  span["column"] = presumed.getColumn();
  return span;
}

Value type_json(clang::QualType type, clang::ASTContext &context) {
  // A reference is C++ only. Dropping it would turn `int &r` into a value
  // parameter that silently loses the write-back, so it stays an unknown type
  // and the frontend refuses it by name. C++ translation units are refused
  // before they reach this function; this is the guard for anything that
  // slips past that check.
  if (type->isReferenceType()) {
    Object reference;
    reference["kind"] = "unknown";
    reference["spelling"] = type.getAsString();
    return Value(std::move(reference));
  }

  if (type->isVoidType()) {
    return Value(scalar("void", nullptr));
  }
  if (type->isBooleanType()) {
    return Value(scalar("bool", nullptr));
  }
  if (const auto *array = context.getAsConstantArrayType(type)) {
    Object node;
    node["kind"] = "array";
    node["elem"] = type_json(array->getElementType(), context);
    node["len"] = array->getSize().getZExtValue();
    return Value(std::move(node));
  }
  if (type->isPointerType()) {
    Object pointer;
    pointer["kind"] = "pointer";
    clang::QualType pointee = type->getPointeeType();
    pointer["pointee"] = type_json(pointee, context);
    pointer["pointee_const"] = pointee.isConstQualified();
    return Value(std::move(pointer));
  }
  if (auto *typedef_type = type->getAs<clang::TypedefType>()) {
    Object named;
    named["kind"] = "named";
    named["name"] = typedef_type->getDecl()->getNameAsString();
    named["canonical"] =
        type_json(typedef_type->getDecl()->getUnderlyingType(), context);
    return Value(std::move(named));
  }
  if (const auto *enum_type = type->getAs<clang::EnumType>()) {
    std::string name = tag_name(enum_type->getDecl());
    if (name.empty()) {
      return Value(scalar("unknown", "anonymous enum"));
    }
    Object node;
    node["kind"] = "enum";
    node["name"] = name;
    return Value(std::move(node));
  }
  if (const auto *record_type = type->getAs<clang::RecordType>()) {
    std::string name = tag_name(record_type->getDecl());
    if (name.empty()) {
      return Value(scalar("unknown", "anonymous record"));
    }
    Object node;
    node["kind"] = "record";
    node["name"] = name;
    return Value(std::move(node));
  }
  if (type->isIntegerType()) {
    Object integer;
    integer["kind"] = "int";
    integer["bits"] = context.getIntWidth(type);
    integer["signed"] = type->isSignedIntegerType();
    integer["spelling"] = type.getAsString();
    return Value(std::move(integer));
  }
  if (type->isFloatingType()) {
    Object floating;
    floating["kind"] = "float";
    floating["bits"] = context.getTypeSize(type);
    floating["spelling"] = type.getAsString();
    return Value(std::move(floating));
  }

  Object unknown;
  unknown["kind"] = "unknown";
  unknown["spelling"] = type.getAsString();
  return Value(std::move(unknown));
}

Object expr_json(const clang::Expr *expr, clang::ASTContext &context);

Object stmt_json(const clang::Stmt *stmt, clang::ASTContext &context) {
  if (stmt == nullptr) {
    Object empty;
    empty["kind"] = "empty";
    return empty;
  }

  if (auto *compound = clang::dyn_cast<clang::CompoundStmt>(stmt)) {
    Object node;
    node["kind"] = "compound";
    Array children;
    for (const clang::Stmt *child : compound->body()) {
      children.push_back(stmt_json(child, context));
    }
    node["stmts"] = std::move(children);
    return node;
  }

  if (auto *decl_stmt = clang::dyn_cast<clang::DeclStmt>(stmt)) {
    Array declarations;
    for (const clang::Decl *decl : decl_stmt->decls()) {
      if (auto *variable = clang::dyn_cast<clang::VarDecl>(decl)) {
        Object node;
        node["kind"] = "decl";
        node["name"] = variable->getNameAsString();
        node["type"] = type_json(variable->getType(), context);
        if (const clang::Expr *init = variable->getInit()) {
          node["init"] = expr_json(init, context);
        } else {
          node["init"] = nullptr;
        }
        node["span"] = span_json(variable->getLocation(), context);
        declarations.push_back(std::move(node));
      }
    }
    if (declarations.size() == 1) {
      return *declarations.begin()->getAsObject();
    }
    Object node;
    node["kind"] = "compound";
    node["stmts"] = std::move(declarations);
    return node;
  }

  if (auto *for_stmt = clang::dyn_cast<clang::ForStmt>(stmt)) {
    Object node;
    node["kind"] = "for";
    if (const clang::Stmt *init = for_stmt->getInit()) {
      node["init"] = stmt_json(init, context);
    } else {
      node["init"] = nullptr;
    }
    if (const clang::Expr *cond = for_stmt->getCond()) {
      node["cond"] = expr_json(cond, context);
    } else {
      node["cond"] = nullptr;
    }
    if (const clang::Expr *step = for_stmt->getInc()) {
      node["step"] = expr_json(step, context);
    } else {
      node["step"] = nullptr;
    }
    node["body"] = stmt_json(for_stmt->getBody(), context);
    node["span"] = span_json(for_stmt->getBeginLoc(), context);
    return node;
  }

  if (auto *while_stmt = clang::dyn_cast<clang::WhileStmt>(stmt)) {
    Object node;
    node["kind"] = "while";
    node["cond"] = expr_json(while_stmt->getCond(), context);
    node["body"] = stmt_json(while_stmt->getBody(), context);
    node["span"] = span_json(while_stmt->getBeginLoc(), context);
    return node;
  }

  if (auto *if_stmt = clang::dyn_cast<clang::IfStmt>(stmt)) {
    Object node;
    node["kind"] = "if";
    node["cond"] = expr_json(if_stmt->getCond(), context);
    node["then_branch"] = stmt_json(if_stmt->getThen(), context);
    if (const clang::Stmt *else_branch = if_stmt->getElse()) {
      node["else_branch"] = stmt_json(else_branch, context);
    } else {
      node["else_branch"] = nullptr;
    }
    node["span"] = span_json(if_stmt->getBeginLoc(), context);
    return node;
  }

  if (clang::isa<clang::BreakStmt>(stmt)) {
    Object node;
    node["kind"] = "break";
    node["span"] = span_json(stmt->getBeginLoc(), context);
    return node;
  }

  if (clang::isa<clang::ContinueStmt>(stmt)) {
    Object node;
    node["kind"] = "continue";
    node["span"] = span_json(stmt->getBeginLoc(), context);
    return node;
  }

  if (auto *do_stmt = clang::dyn_cast<clang::DoStmt>(stmt)) {
    Object node;
    node["kind"] = "do_while";
    node["body"] = stmt_json(do_stmt->getBody(), context);
    node["cond"] = expr_json(do_stmt->getCond(), context);
    node["span"] = span_json(do_stmt->getBeginLoc(), context);
    return node;
  }

  if (auto *switch_stmt = clang::dyn_cast<clang::SwitchStmt>(stmt)) {
    Object node;
    node["kind"] = "switch";
    node["scrutinee"] = expr_json(switch_stmt->getCond(), context);

    Array cases;
    std::optional<size_t> current;
    bool unattributed = false;

    auto begin_case = [&](std::optional<int64_t> value) {
      Object entry;
      if (value.has_value()) {
        entry["label"] = *value;
      } else {
        entry["label"] = nullptr;
      }
      entry["stmts"] = Array();
      entry["falls_through"] = false;
      cases.push_back(std::move(entry));
      current = cases.size() - 1;
    };

    // A switch body is a list of statements where each case owns the
    // statements that follow it. Nested `case` labels (empty fallthrough) are
    // separate arms with empty bodies. clang keeps only the first statement of
    // an arm under the label and leaves the rest as siblings of it, so a
    // statement belongs to an arm when a label precedes it in the body.
    std::function<void(const clang::Stmt *, bool)> append = [&](const clang::Stmt *child,
                                                               bool inside_case) {
      if (child == nullptr) {
        return;
      }
      if (auto *case_stmt = clang::dyn_cast<clang::CaseStmt>(child)) {
        auto value = case_stmt->getLHS()->EvaluateKnownConstInt(context);
        bool is_unsigned = case_stmt->getLHS()->getType()->isUnsignedIntegerOrEnumerationType();
        begin_case(constant_value(value, is_unsigned));
        append(case_stmt->getSubStmt(), true);
        return;
      }
      if (auto *default_stmt = clang::dyn_cast<clang::DefaultStmt>(child)) {
        begin_case(std::nullopt);
        append(default_stmt->getSubStmt(), true);
        return;
      }
      if (auto *compound = clang::dyn_cast<clang::CompoundStmt>(child)) {
        for (const clang::Stmt *inner : compound->body()) {
          append(inner, inside_case || current.has_value());
        }
        return;
      }
      if (!inside_case || !current.has_value()) {
        // A statement before the first label, or one the arms do not own.
        // Translating the surrounding arms would silently drop it, and
        // document 06 section 10.2 flags such a switch.
        unattributed = true;
        return;
      }
      if (auto *array = cases[*current].getAsObject()->getArray("stmts")) {
        array->push_back(stmt_json(child, context));
      }
    };

    append(switch_stmt->getBody(), false);
    if (unattributed) {
      Object unsupported;
      unsupported["kind"] = "unsupported";
      unsupported["spelling"] = "switch with a statement outside every case";
      unsupported["span"] = span_json(switch_stmt->getBeginLoc(), context);
      return unsupported;
    }

    // A case falls through when its last statement can reach the next case.
    for (size_t index = 0; index + 1 < cases.size(); ++index) {
      auto *entry = cases[index].getAsObject();
      auto *stmts = entry->getArray("stmts");
      bool falls = stmts == nullptr || stmts->empty();
      if (!falls) {
        const Value &last = stmts->back();
        std::optional<llvm::StringRef> kind = last.getAsObject()
                                                 ? last.getAsObject()->getString("kind")
                                                 : std::nullopt;
        // `continue` leaves the switch for the enclosing loop, so the next
        // case is not reached and the arm does not fall through.
        falls = !(kind && (*kind == "break" || *kind == "return" || *kind == "continue"));
      }
      (*entry)["falls_through"] = falls;
    }
    if (!cases.empty()) {
      (*cases.back().getAsObject())["falls_through"] = false;
    }

    node["cases"] = std::move(cases);
    node["span"] = span_json(switch_stmt->getBeginLoc(), context);
    return node;
  }

  if (auto *return_stmt = clang::dyn_cast<clang::ReturnStmt>(stmt)) {
    Object node;
    node["kind"] = "return";
    if (const clang::Expr *value = return_stmt->getRetValue()) {
      node["value"] = expr_json(value, context);
    } else {
      node["value"] = nullptr;
    }
    node["span"] = span_json(return_stmt->getBeginLoc(), context);
    return node;
  }

  if (clang::isa<clang::NullStmt>(stmt)) {
    Object node;
    node["kind"] = "empty";
    return node;
  }

  if (auto *expr = clang::dyn_cast<clang::Expr>(stmt)) {
    Object node;
    node["kind"] = "expr";
    node["expr"] = expr_json(expr, context);
    node["span"] = span_json(expr->getBeginLoc(), context);
    return node;
  }

  Object node;
  node["kind"] = "unsupported";
  node["spelling"] = stmt->getStmtClassName();
  node["span"] = span_json(stmt->getBeginLoc(), context);
  return node;
}

Object expr_json(const clang::Expr *expr, clang::ASTContext &context) {
  if (auto *literal = clang::dyn_cast<clang::IntegerLiteral>(expr)) {
    Object node;
    node["kind"] = "int_lit";
    bool is_unsigned = expr->getType()->isUnsignedIntegerOrEnumerationType();
    node["value"] = constant_value(literal->getValue(), is_unsigned);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *literal = clang::dyn_cast<clang::FloatingLiteral>(expr)) {
    Object node;
    node["kind"] = "float_lit";
    node["value"] = literal->getValue().convertToDouble();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *literal = clang::dyn_cast<clang::StringLiteral>(expr)) {
    Object node;
    node["kind"] = "string_lit";
    node["value"] = literal->getBytes().str();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *literal = clang::dyn_cast<clang::CharacterLiteral>(expr)) {
    Object node;
    node["kind"] = "char_lit";
    node["value"] = literal->getValue();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  // `sizeof` is resolved here, against the target the exporter is compiling
  // for, so the frontend never has to model C layout itself.
  if (auto *size = clang::dyn_cast<clang::UnaryExprOrTypeTraitExpr>(expr)) {
    if (size->getKind() == clang::UETT_SizeOf) {
      clang::QualType measured = size->isArgumentType()
                                     ? size->getArgumentType()
                                     : size->getArgumentExpr()->getType();
      Object node;
      node["kind"] = "int_lit";
      node["value"] = static_cast<int64_t>(
          context.getTypeSizeInChars(measured).getQuantity());
      node["type"] = type_json(expr->getType(), context);
      return node;
    }
  }

  if (auto *reference = clang::dyn_cast<clang::DeclRefExpr>(expr)) {
    Object node;
    node["kind"] = "decl_ref";
    node["name"] = reference->getDecl()->getNameAsString();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *member = clang::dyn_cast<clang::MemberExpr>(expr)) {
    Object node;
    node["kind"] = "member";
    node["base"] = expr_json(member->getBase(), context);
    node["field"] = member->getMemberNameInfo().getAsString();
    node["arrow"] = member->isArrow();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *conditional = clang::dyn_cast<clang::ConditionalOperator>(expr)) {
    Object node;
    node["kind"] = "cond";
    node["cond"] = expr_json(conditional->getCond(), context);
    node["then_branch"] = expr_json(conditional->getTrueExpr(), context);
    node["else_branch"] = expr_json(conditional->getFalseExpr(), context);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *list = clang::dyn_cast<clang::InitListExpr>(expr)) {
    Object node;
    node["kind"] = "init_list";
    Array elems;
    for (const clang::Expr *elem : list->inits()) {
      elems.push_back(expr_json(elem, context));
    }
    node["elems"] = std::move(elems);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *assign = clang::dyn_cast<clang::CompoundAssignOperator>(expr)) {
    Object node;
    node["kind"] = "assign";
    node["op"] = assign->getOpcodeStr().str();
    node["lhs"] = expr_json(assign->getLHS(), context);
    node["rhs"] = expr_json(assign->getRHS(), context);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *binary = clang::dyn_cast<clang::BinaryOperator>(expr)) {
    Object node;
    node["kind"] = binary->isAssignmentOp() ? "assign" : "binary";
    node["op"] = binary->getOpcodeStr().str();
    node["lhs"] = expr_json(binary->getLHS(), context);
    node["rhs"] = expr_json(binary->getRHS(), context);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *unary = clang::dyn_cast<clang::UnaryOperator>(expr)) {
    Object node;
    node["kind"] = "unary";
    node["op"] = clang::UnaryOperator::getOpcodeStr(unary->getOpcode()).str();
    node["operand"] = expr_json(unary->getSubExpr(), context);
    node["postfix"] = unary->isPostfix();
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *index = clang::dyn_cast<clang::ArraySubscriptExpr>(expr)) {
    Object node;
    node["kind"] = "index";
    node["base"] = expr_json(index->getBase(), context);
    node["index"] = expr_json(index->getIdx(), context);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *call = clang::dyn_cast<clang::CallExpr>(expr)) {
    Object node;
    node["kind"] = "call";
    if (const clang::FunctionDecl *callee = call->getDirectCallee()) {
      node["callee"] = callee->getNameAsString();
    } else {
      node["callee"] = "<indirect>";
    }
    Array args;
    for (const clang::Expr *arg : call->arguments()) {
      args.push_back(expr_json(arg, context));
    }
    node["args"] = std::move(args);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *cast = clang::dyn_cast<clang::CStyleCastExpr>(expr)) {
    Object node;
    node["kind"] = "cast";
    node["to"] = type_json(cast->getTypeAsWritten(), context);
    node["expr"] = expr_json(cast->getSubExpr(), context);
    node["implicit"] = false;
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *cast = clang::dyn_cast<clang::ImplicitCastExpr>(expr)) {
    Object node;
    node["kind"] = "cast";
    node["to"] = type_json(expr->getType(), context);
    node["expr"] = expr_json(cast->getSubExpr(), context);
    node["implicit"] = true;
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  if (auto *paren = clang::dyn_cast<clang::ParenExpr>(expr)) {
    Object node;
    node["kind"] = "paren";
    node["expr"] = expr_json(paren->getSubExpr(), context);
    node["type"] = type_json(expr->getType(), context);
    return node;
  }

  Object node;
  node["kind"] = "unsupported";
  node["spelling"] = expr->getStmtClassName();
  node["type"] = type_json(expr->getType(), context);
  return node;
}

/// How many leading tokens of a function-like macro's token list are the name
/// and the parameter list, found by matching the first parenthesized group.
///
/// Clang versions disagree about how much of the definition the token list
/// holds, so the body is taken from here when the token counter leaves nothing.
std::size_t parameter_list_size(llvm::ArrayRef<clang::Token> tokens) {
  std::size_t index = 0;
  while (index < tokens.size() && tokens[index].isNot(clang::tok::l_paren)) {
    ++index;
  }
  if (index == tokens.size()) {
    return tokens.size();
  }
  int depth = 0;
  for (; index < tokens.size(); ++index) {
    if (tokens[index].is(clang::tok::l_paren)) {
      ++depth;
    } else if (tokens[index].is(clang::tok::r_paren)) {
      --depth;
      if (depth == 0) {
        return index + 1;
      }
    }
  }
  return tokens.size();
}

/// Whether a macro name is reserved to the implementation, which the driver
/// predefines on its own instead of the user choosing it.
bool reserved_name(const std::string &name) {
  if (name.size() < 2 || name[0] != '_') {
    return false;
  }
  return name[1] == '_' || (name[1] >= 'A' && name[1] <= 'Z');
}

/// What the preprocessor saw: macro definitions and the line ranges each
/// conditional branch covers. The frontend needs both to keep configuration
/// structure instead of translating one preprocessed program.
struct PreprocessorFacts {
  std::vector<Object> macros;
  std::vector<Object> regions;
  std::vector<std::string> defines;
};

/// Join two conditions with `&&`, parenthesizing the right-hand side so the
/// text keeps the grouping the preprocessor stack had.
std::string conjunction(const std::string &parent, const std::string &branch) {
  if (parent.empty()) {
    return branch;
  }
  if (branch.empty()) {
    return parent;
  }
  return parent + " && (" + branch + ")";
}

std::string negation(const std::string &condition) {
  if (condition.empty()) {
    return "0";
  }
  return "!(" + condition + ")";
}

/// Collect macro definitions and conditional-compilation regions.
///
/// A region records the lines one branch covers and the condition that
/// selected it, so the frontend can give every item the condition under which
/// it exists. Regions nest: the innermost region wins for a line, and its
/// condition already contains the conditions around it.
/// Drop the entry a macro name already has, so the export keeps the
/// definition in force when the file is read to the end. A macro can be
/// redefined after `#undef`, and the schema rejects duplicate names.
void forget_macro(PreprocessorFacts &facts, const std::string &name) {
  auto &macros = facts.macros;
  macros.erase(std::remove_if(macros.begin(), macros.end(),
                              [&](const Object &item) {
                                return item.getString("name").value_or("") ==
                                       name;
                              }),
               macros.end());
}

class PreprocessorCollector : public clang::PPCallbacks {
public:
  PreprocessorCollector(clang::ASTContext &context, PreprocessorFacts &facts)
      : context(context), facts(facts) {}

  void MacroDefined(const clang::Token &name_token,
                    const clang::MacroDirective *directive) override {
    const clang::MacroInfo *info = directive->getMacroInfo();
    if (info == nullptr || info->isBuiltinMacro()) {
      return;
    }
    clang::SourceLocation location = info->getDefinitionLoc();
    auto &source = context.getSourceManager();
    std::string name = name_token.getIdentifierInfo() != nullptr
                           ? name_token.getIdentifierInfo()->getName().str()
                           : token_spelling(name_token);
    if (source.isWrittenInCommandLineFile(location)) {
      // A command-line define is part of the exported configuration, not a
      // definition the file contains. Reserved names (`__x`, `_X`) are the
      // driver's own predefines, not configuration the user chose.
      if (!reserved_name(name)) {
        facts.defines.push_back(name);
      }
      return;
    }
    if (!source.isWrittenInMainFile(location)) {
      return;
    }

    Object node;
    node["name"] = name;
    Array params;
    std::size_t skip = 0;
    if (info->isFunctionLike()) {
      for (const clang::IdentifierInfo *param : info->params()) {
        params.push_back(param->getName().str());
      }
      // The token list of a function-like macro starts with the name and its
      // parameter list; neither is part of the replacement body, and Clang
      // reports how many tokens the replacement itself has.
      skip = info->tokens().size() - info->getNumTokens();
    }
    std::string body;
    std::size_t index = 0;
    for (const clang::Token &token : info->tokens()) {
      if (index++ < skip) {
        continue;
      }
      if (!body.empty()) {
        body.push_back(' ');
      }
      body += token_spelling(token);
    }
    if (info->isFunctionLike()) {
      if (body.empty() && !info->tokens().empty()) {
        skip = parameter_list_size(info->tokens());
        body.clear();
        index = 0;
        for (const clang::Token &token : info->tokens()) {
          if (index++ < skip) {
            continue;
          }
          if (!body.empty()) {
            body.push_back(' ');
          }
          body += token_spelling(token);
        }
      }
      node["params"] = std::move(params);
    }
    node["body"] = body;
    node["span"] = span_json(location, context);
    forget_macro(facts, name);
    facts.macros.push_back(std::move(node));
  }

  /// A macro that the file undefines is no longer part of the configuration it
  /// leaves behind, so its definition and its name stop being exported.
  void MacroUndefined(const clang::Token &name_token,
                      const clang::MacroDefinition &,
                      const clang::MacroDirective *) override {
    std::string name = name_token.getIdentifierInfo() != nullptr
                           ? name_token.getIdentifierInfo()->getName().str()
                           : token_spelling(name_token);
    forget_macro(facts, name);
    facts.defines.erase(
        std::remove(facts.defines.begin(), facts.defines.end(), name),
        facts.defines.end());
  }

  void If(clang::SourceLocation location, clang::SourceRange range,
          clang::PPCallbacks::ConditionValueKind) override {
    push(location, condition_text(range));
  }

  void Ifdef(clang::SourceLocation location, const clang::Token &name,
             const clang::MacroDefinition &) override {
    push(location, "defined(" + token_spelling(name) + ")");
  }

  void Ifndef(clang::SourceLocation location, const clang::Token &name,
              const clang::MacroDefinition &) override {
    push(location, "!defined(" + token_spelling(name) + ")");
  }

  void Elif(clang::SourceLocation location, clang::SourceRange range,
            clang::PPCallbacks::ConditionValueKind, clang::SourceLocation) override {
    alternate(location, condition_text(range));
  }

  void Else(clang::SourceLocation location, clang::SourceLocation) override {
    alternate(location, std::string());
  }

  void Endif(clang::SourceLocation location, clang::SourceLocation) override {
    close(location);
    if (!stack.empty()) {
      stack.pop_back();
    }
  }

private:
  struct Frame {
    /// Line of the directive that opened this branch.
    unsigned directive_line;
    /// Condition of the code around the whole directive.
    std::string parent;
    /// Condition of the branch currently open, relative to `parent`.
    std::string branch;
    /// Accumulated condition of every branch tested so far, for `#elif`.
    std::string chain;
    /// Whether the directive is in the file being exported. Directives in a
    /// header still nest, but they describe code that is not in the export.
    bool recorded;
  };

  void push(clang::SourceLocation location, const std::string &branch) {
    Frame frame;
    frame.directive_line = line_of(location);
    frame.parent = outer_condition();
    frame.branch = branch;
    frame.chain = branch;
    frame.recorded = context.getSourceManager().isWrittenInMainFile(location);
    stack.push_back(std::move(frame));
  }

  void alternate(clang::SourceLocation location, const std::string &branch) {
    close(location);
    if (stack.empty()) {
      return;
    }
    Frame &frame = stack.back();
    if (branch.empty()) {
      frame.branch = negation(frame.chain);
      frame.chain = "1";
    } else {
      frame.branch = conjunction(negation(frame.chain), branch);
      frame.chain = "(" + frame.chain + ") || (" + branch + ")";
    }
    frame.directive_line = line_of(location);
  }

  /// End the branch that is open at `location`, one line before it.
  void close(clang::SourceLocation location) {
    if (stack.empty()) {
      return;
    }
    const Frame &frame = stack.back();
    if (!frame.recorded) {
      return;
    }
    unsigned first = frame.directive_line + 1;
    unsigned last = line_of(location);
    if (last == 0 || last <= first) {
      return;
    }
    Object region;
    region["start_line"] = first;
    region["end_line"] = last - 1;
    region["condition"] = conjunction(frame.parent, frame.branch);
    facts.regions.push_back(std::move(region));
  }

  std::string outer_condition() const {
    std::string condition;
    for (const Frame &frame : stack) {
      if (!frame.recorded) {
        continue;
      }
      condition = conjunction(condition, frame.branch);
    }
    return condition;
  }

  unsigned line_of(clang::SourceLocation location) const {
    auto presumed = context.getSourceManager().getPresumedLoc(location);
    return presumed.isInvalid() ? 0 : presumed.getLine();
  }

  std::string condition_text(clang::SourceRange range) {
    auto &source = context.getSourceManager();
    auto text = clang::Lexer::getSourceText(
        clang::CharSourceRange::getTokenRange(range), source,
        context.getLangOpts());
    return text.trim().str();
  }

  std::string token_spelling(const clang::Token &token) {
    auto &source = context.getSourceManager();
    bool invalid = false;
    std::string spelling = clang::Lexer::getSpelling(
        token, source, context.getLangOpts(), &invalid);
    if (invalid || spelling.empty()) {
      return token.getIdentifierInfo() != nullptr
                 ? token.getIdentifierInfo()->getName().str()
                 : std::string();
    }
    return spelling;
  }

  clang::ASTContext &context;
  PreprocessorFacts &facts;
  std::vector<Frame> stack;
};

class AstVisitor : public clang::RecursiveASTVisitor<AstVisitor> {
public:
  struct Output {
    std::vector<Object> functions;
    std::vector<Object> records;
    std::vector<Object> enums;
    std::vector<Object> globals;
  };

  AstVisitor(clang::ASTContext &context, Output &output)
      : context(context), output(output) {}

  bool VisitRecordDecl(clang::RecordDecl *record) {
    if (!record->isCompleteDefinition() || record->getDeclContext()->isFunctionOrMethod()) {
      return true;
    }
    auto &source = context.getSourceManager();
    if (!source.isWrittenInMainFile(record->getLocation())) {
      return true;
    }
    // A record declared only through a typedef names itself after the
    // typedef; one that has neither is not representable.
    std::string name = tag_name(record);
    if (name.empty()) {
      return true;
    }
    Object node;
    node["name"] = name;
    // A union's fields overlap; the translator refuses one by name until the
    // layout model can emit it, so the fact has to survive the export.
    node["kind"] = record->isUnion() ? "union" : "struct";
    clang::QualType self = context.getRecordType(record);
    node["size"] = static_cast<int64_t>(context.getTypeSizeInChars(self).getQuantity());
    node["align"] = static_cast<int64_t>(context.getTypeAlignInChars(self).getQuantity());
    node["span"] = span_json(record->getLocation(), context);
    Array fields;
    for (const clang::FieldDecl *field : record->fields()) {
      Object entry;
      entry["name"] = field->getNameAsString();
      entry["type"] = type_json(field->getType(), context);
      entry["span"] = span_json(field->getLocation(), context);
      fields.push_back(std::move(entry));
    }
    node["fields"] = std::move(fields);
    output.records.push_back(std::move(node));
    return true;
  }

  bool VisitEnumDecl(clang::EnumDecl *item) {
    if (!item->isCompleteDefinition()) {
      return true;
    }
    auto &source = context.getSourceManager();
    if (!source.isWrittenInMainFile(item->getLocation())) {
      return true;
    }
    std::string name = tag_name(item);
    if (name.empty()) {
      return true;
    }
    Object node;
    node["name"] = name;
    node["underlying"] = type_json(item->getIntegerType(), context);
    node["span"] = span_json(item->getLocation(), context);
    Array variants;
    for (const clang::EnumConstantDecl *constant : item->enumerators()) {
      Object entry;
      entry["name"] = constant->getNameAsString();
      entry["value"] = constant_value(constant->getInitVal());
      variants.push_back(std::move(entry));
    }
    node["variants"] = std::move(variants);
    output.enums.push_back(std::move(node));
    return true;
  }

  bool VisitVarDecl(clang::VarDecl *variable) {
    if (!variable->getDeclContext()->isTranslationUnit()) {
      return true;
    }
    auto &source = context.getSourceManager();
    if (!source.isWrittenInMainFile(variable->getLocation())) {
      return true;
    }
    if (variable->getStorageClass() == clang::SC_Extern && !variable->hasInit()) {
      return true;
    }
    Object node;
    node["name"] = variable->getNameAsString();
    node["type"] = type_json(variable->getType(), context);
    node["is_const"] = variable->getType().isConstQualified();
    node["linkage"] = variable->isExternallyVisible() ? "external" : "internal";
    node["span"] = span_json(variable->getLocation(), context);
    if (const clang::Expr *init = variable->getInit()) {
      node["init"] = expr_json(init, context);
    } else {
      node["init"] = nullptr;
    }
    output.globals.push_back(std::move(node));
    return true;
  }

  bool VisitFunctionDecl(clang::FunctionDecl *function) {
    if (!function->doesThisDeclarationHaveABody()) {
      return true;
    }
    auto &source = context.getSourceManager();
    if (!source.isWrittenInMainFile(function->getLocation())) {
      return true;
    }

    Object node;
    node["name"] = function->getNameAsString();
    node["linkage"] = function->isExternallyVisible() ? "external" : "internal";
    node["return_type"] = type_json(function->getReturnType(), context);

    Array params;
    for (const clang::ParmVarDecl *param : function->parameters()) {
      Object parameter;
      if (!param->getName().empty()) {
        parameter["name"] = param->getNameAsString();
      }
      parameter["type"] = type_json(param->getType(), context);
      params.push_back(std::move(parameter));
    }
    node["params"] = std::move(params);
    node["body"] = stmt_json(function->getBody(), context);
    node["span"] = span_json(function->getLocation(), context);
    output.functions.push_back(std::move(node));
    return true;
  }

private:
  clang::ASTContext &context;
  Output &output;
};

Object target_json(clang::ASTContext &context) {
  const clang::TargetInfo &target = context.getTargetInfo();
  std::string triple = target.getTriple().str();

  Object node;
  node["triple"] = triple;
  node["pointer_bits"] = target.getPointerWidth(clang::LangAS::Default);
  node["int_bits"] = target.getIntWidth();
  node["long_bits"] = target.getLongWidth();
  node["long_long_bits"] = target.getLongLongWidth();
  node["char_signed"] = static_cast<bool>(context.getLangOpts().CharIsSigned);
  node["endian"] = target.isBigEndian() ? "big" : "little";
  return node;
}

class AstConsumer : public clang::ASTConsumer {
public:
  AstConsumer(AstState &state, std::string file,
              PreprocessorFacts &preprocessor)
      : state(state), file(std::move(file)), preprocessor(preprocessor) {}

  void HandleTranslationUnit(clang::ASTContext &context) override {
    // The exporter reads C. The C++ core is milestone M6 (document 11), and
    // until it exists the constructs C++ adds here -- references, classes,
    // overloads, templates -- would either be dropped or read as C, which
    // changes behavior instead of refusing it.
    if (context.getLangOpts().CPlusPlus) {
      if (state.refused.empty()) {
        state.refused =
            "C++ input is not translated yet: the C++ core is milestone M6 "
            "(docs/project/roadmap.md); translate C sources at this build point";
      }
      return;
    }

    if (!state.target.has_value()) {
      state.target = target_json(context);
    }

    AstVisitor::Output output;
    AstVisitor visitor(context, output);
    visitor.TraverseDecl(context.getTranslationUnitDecl());

    Object unit;
    unit["file"] = file;
    auto attach = [&](const char *key, std::vector<Object> &objects) {
      Array array;
      for (Object &object : objects) {
        array.push_back(std::move(object));
      }
      unit[key] = std::move(array);
    };
    attach("functions", output.functions);
    attach("records", output.records);
    attach("enums", output.enums);
    attach("globals", output.globals);

    Array macros;
    for (Object &macro : preprocessor.macros) {
      macros.push_back(std::move(macro));
    }
    unit["macros"] = std::move(macros);

    // Regions are ordered by where they start so the export is stable.
    std::sort(preprocessor.regions.begin(), preprocessor.regions.end(),
              [](const Object &left, const Object &right) {
                auto start = [](const Object &region) {
                  return region.getInteger("start_line").value_or(0);
                };
                auto end = [](const Object &region) {
                  return region.getInteger("end_line").value_or(0);
                };
                if (start(left) != start(right)) {
                  return start(left) < start(right);
                }
                return end(left) < end(right);
              });
    Array regions;
    for (Object &region : preprocessor.regions) {
      regions.push_back(std::move(region));
    }
    unit["conditional_regions"] = std::move(regions);

    for (const std::string &name : preprocessor.defines) {
      state.defines.push_back(name);
    }
    state.units.push_back(std::move(unit));
  }

private:
  AstState &state;
  std::string file;
  PreprocessorFacts &preprocessor;
};

class AstAction : public clang::ASTFrontendAction {
public:
  explicit AstAction(AstState &state) : state(state) {}

  std::unique_ptr<clang::ASTConsumer>
  CreateASTConsumer(clang::CompilerInstance &instance,
                    llvm::StringRef file) override {
    auto facts = std::make_unique<PreprocessorFacts>();
    PreprocessorFacts &reference = *facts;
    instance.getPreprocessor().addPPCallbacks(
        std::make_unique<PreprocessorCollector>(instance.getASTContext(),
                                                reference));
    owned.push_back(std::move(facts));
    return std::make_unique<AstConsumer>(state, file.str(), reference);
  }

private:
  AstState &state;
  /// The facts a consumer reads live for as long as this action does.
  std::vector<std::unique_ptr<PreprocessorFacts>> owned;
};

class AstActionFactory : public clang::tooling::FrontendActionFactory {
public:
  explicit AstActionFactory(AstState &state) : state(state) {}

  std::unique_ptr<clang::FrontendAction> create() override {
    return std::make_unique<AstAction>(state);
  }

private:
  AstState &state;
};

} // namespace

int main(int argc, char **argv) {
  std::string compdb;
  std::string file;

  for (int index = 1; index < argc; ++index) {
    std::string argument = argv[index];
    if (argument == "--compdb" && index + 1 < argc) {
      compdb = argv[++index];
    } else if (argument == "--file" && index + 1 < argc) {
      file = argv[++index];
    } else {
      llvm::errs() << "usage: ferricast-exporter --compdb <compile_commands.json> "
                      "[--file <source>]\n";
      return 2;
    }
  }

  if (compdb.empty()) {
    llvm::errs() << "ferricast-exporter: --compdb is required\n";
    return 2;
  }

  std::string error;
  std::unique_ptr<clang::tooling::CompilationDatabase> database =
      clang::tooling::JSONCompilationDatabase::loadFromFile(
          compdb, error, clang::tooling::JSONCommandLineSyntax::AutoDetect);
  if (!database) {
    llvm::errs() << "ferricast-exporter: " << error << "\n";
    return 3;
  }

  std::vector<std::string> files;
  if (!file.empty()) {
    files.push_back(file);
  } else {
    files = database->getAllFiles();
  }
  if (files.empty()) {
    llvm::errs() << "ferricast-exporter: no source files in " << compdb << "\n";
    return 3;
  }

  clang::tooling::ClangTool tool(*database, files);
  AstState state;
  AstActionFactory factory(state);
  int result = tool.run(&factory);
  if (result != 0) {
    return result;
  }

  if (!state.refused.empty()) {
    llvm::errs() << "ferricast-exporter: " << state.refused << "\n";
    return 3;
  }

  if (!state.target.has_value()) {
    llvm::errs() << "ferricast-exporter: no translation unit was read\n";
    return 4;
  }

  Object root;
  root["schema"] = "ferricast-ast/1";
  root["target"] = std::move(*state.target);

  std::sort(state.defines.begin(), state.defines.end());
  state.defines.erase(std::unique(state.defines.begin(), state.defines.end()),
                      state.defines.end());
  Array defines;
  for (const std::string &name : state.defines) {
    defines.push_back(name);
  }
  root["defines"] = std::move(defines);

  std::sort(state.units.begin(), state.units.end(),
            [](const Object &left, const Object &right) {
              return left.getString("file").value_or("") <
                     right.getString("file").value_or("");
            });

  Array units;
  for (Object &unit : state.units) {
    units.push_back(std::move(unit));
  }
  root["translation_units"] = std::move(units);

  llvm::json::OStream stream(llvm::outs());
  stream.value(Value(std::move(root)));
  llvm::outs() << "\n";
  return 0;
}
